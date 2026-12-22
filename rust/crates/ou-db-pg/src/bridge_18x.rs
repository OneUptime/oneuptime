//! Historical OneUptime TypeORM schema migrations replayed directly by
//! `oneuptime migrate` (`ou-db-pg`).
//!
//! Any existing OneUptime database (from `InitialMigration1717605043663`
//! through `18.7.6`) can have its PostgreSQL schema brought straight up to the
//! frozen baseline in Rust:
//! - `baseline/typeorm_bridge.json.gz` holds all 1,387 post-initial TypeORM
//!   schema migrations shipped through `18.7.6` (extracted verbatim from tag
//!   `18.7.6`), with every `OnlineDdl` index/foreign-key call lowered to an
//!   idempotent online step and dynamic migrations dispatched to native Rust
//!   handlers in [`crate::bridge_custom`].
//! - `BRIDGE_TYPEORM_MIGRATIONS` in [`crate::baseline`] holds the 2 post-`18.7.0`
//!   migrations baked into the frozen baseline.
//!
//! Together they cover all 1,389 post-initial TypeORM migrations in
//! `baseline/typeorm_migrations.tsv`.

#[cfg(test)]
use crate::baseline::preview;
use crate::baseline::BRIDGE_TYPEORM_MIGRATIONS;
use crate::bridge_custom::{
    add_inventory_item_project_entity_key_index, backfill_incident_custom_field_variable_keys,
    backfill_monitor_network_device, convert_legacy_incident_forms,
    convert_security_case_value_references, create_index_best_effort,
    dedupe_telemetry_exception_fingerprint, drop_constraint_unless_on_delete, execute_sql_params,
    make_escalation_rule_responders_unique, merge_duplicate_hosts_and_add_unique_host_identifier,
    migrate_telemetry_service_to_service, public_table_exists, remove_sample_project,
    run_long_statement, BridgeSqlParam,
};
use crate::schema_migrations::{set_local_lock_timeout, MigrationAttemptError};
use crate::sql_script::split_statements;
use crate::PgError;
use flate2::read::GzDecoder;
use serde::Deserialize;
use sqlx::{Connection, Executor, PgConnection, Row};
use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;
use uuid::Uuid;

const BRIDGE_ALL_GZ: &[u8] = include_bytes!("../baseline/typeorm_bridge.json.gz");

#[cfg(test)]
const FIRST_18_0_0_TIMESTAMP: i64 = 1_809_187_821_478;

const MAX_METRIC_TYPE_MERGE_ATTEMPTS: usize = 5;
const METRIC_TYPE_UNIQUE_INDEX_NAME: &str = "IDX_ec9ab273ef86103f8d59c2aad7";
const METRIC_TYPE_UNIQUE_INDEX_QUOTED: &str = r#""IDX_ec9ab273ef86103f8d59c2aad7""#;
const METRIC_TYPE_UNIQUE_INDEX_SQL: &str = r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "IDX_ec9ab273ef86103f8d59c2aad7" ON "MetricType" ("projectId", "name")"#;

/// One step of a historical TypeORM bridge migration.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BridgeStep {
    /// Plain SQL statement executed verbatim.
    Sql {
        /// SQL text.
        sql: String,
    },
    /// Parameterized SQL statement (`$1..$N`) with static parameters.
    SqlParams {
        /// SQL text.
        sql: String,
        /// Bound parameters in `$1..$N` order.
        params: Vec<BridgeSqlParam>,
    },
    /// `OnlineDdl.runLongStatement`: runs outside a transaction with extended
    /// statement and lock timeouts.
    LongSql {
        /// SQL text.
        sql: String,
        /// Optional bound parameters.
        #[serde(default)]
        params: Vec<BridgeSqlParam>,
    },
    /// Skips all remaining steps of this migration (still recording it in
    /// `public.migrations`) if `table` already exists in `public`.
    SkipRemainingIfTableExists {
        /// Unquoted table name in `public`.
        table: String,
    },
    /// `KeepOnCallTimelineHistory1799750000000`: drops `constraint_name` on
    /// `table` unless its `pg_constraint.confdeltype` already matches
    /// `keep_on_delete`.
    #[serde(rename_all = "camelCase")]
    DropConstraintUnlessOnDelete {
        /// Quoted table identifier.
        table: String,
        /// Unquoted constraint name.
        constraint_name: String,
        /// Expected `pg_constraint.confdeltype` code to keep (e.g. `"n"`).
        keep_on_delete: String,
    },
    /// `OnlineDdl.createIndex`: drops any leftover INVALID index, then runs
    /// `CREATE [UNIQUE] INDEX CONCURRENTLY IF NOT EXISTS` outside a transaction.
    #[serde(rename_all = "camelCase")]
    CreateIndex {
        /// Unquoted index name (matched in `pg_class.relname`).
        name: String,
        /// Quoted index identifier (e.g. `"IDX_..."` or `"public"."IDX_..."`).
        quoted_name: String,
        /// Quoted target table identifier (kept for diagnostics).
        quoted_table: String,
        /// Ready-to-run `CREATE [UNIQUE] INDEX CONCURRENTLY IF NOT EXISTS ...`.
        sql: String,
    },
    /// `AddLlmLogProjectCreatedAtIndex1798300000000`: best-effort online index
    /// build that warns instead of failing the migration on timeout.
    #[serde(rename_all = "camelCase")]
    CreateIndexBestEffort {
        /// Ready-to-run `CREATE INDEX CONCURRENTLY IF NOT EXISTS ...`.
        sql: String,
        /// Quoted target table identifier.
        table: String,
        /// Unquoted index name.
        name: String,
        /// Quoted index name.
        quoted_name: String,
    },
    /// `OnlineDdl.dropIndex`: runs `DROP INDEX CONCURRENTLY IF EXISTS` outside
    /// a transaction.
    DropIndex {
        /// Ready-to-run `DROP INDEX CONCURRENTLY IF EXISTS ...`.
        sql: String,
    },
    /// `OnlineDdl.addForeignKey`: adds the constraint `NOT VALID` if absent,
    /// then validates it online outside a transaction.
    #[serde(rename_all = "camelCase")]
    AddForeignKey {
        /// Quoted table identifier (e.g. `"Monitor"`).
        table: String,
        /// Unquoted constraint name (`pg_constraint.conname`).
        name: String,
        /// Quoted constraint name (e.g. `"FK_..."`).
        quoted_name: String,
        /// Constraint definition (`FOREIGN KEY (...) REFERENCES ...`).
        definition: String,
    },
    /// `OnlineDdl.replaceForeignKey`: swaps the constraint `NOT VALID` if
    /// missing or if its referential actions differ, then validates online.
    #[serde(rename_all = "camelCase")]
    ReplaceForeignKey {
        /// Quoted table identifier.
        table: String,
        /// Unquoted constraint name.
        name: String,
        /// Quoted constraint name.
        quoted_name: String,
        /// Constraint definition (`FOREIGN KEY (...) REFERENCES ...`).
        definition: String,
    },
    /// `MigrationName1767979448478`: moves `TelemetryService` rows into `Service`.
    MigrateTelemetryServiceToService,
    /// `MigrationName1779879993421`: deduplicates `TelemetryException` fingerprints.
    DedupeTelemetryExceptionFingerprint,
    /// `AddInventoryItemProjectEntityKeyIndex1795200000000`: row-capped inline index build.
    AddInventoryItemProjectEntityKeyIndex,
    /// `AddIncidentCustomFieldCreateAndNotificationSettings1795800000000`: backfills `variableKey`.
    BackfillIncidentCustomFieldVariableKeys,
    /// `MigrateIncidentFormsToForms1797400000000`: converts `IncidentForm` rows into `Form`.
    ConvertLegacyIncidentForms,
    /// `MergeDuplicateHostsAndAddUniqueHostIdentifier1806700000000`: merges duplicate hosts and builds unique indexes.
    MergeDuplicateHostsAndAddUniqueHostIdentifier,
    /// `AddSecurityCasePrioritiesAndStatuses1807200000000`: rewrites JSON references to priority/status IDs.
    ConvertSecurityCaseValueReferences,
    /// `BackfillMonitorNetworkDevice1809163100000`: paged backfill of `MonitorNetworkDevice`.
    BackfillMonitorNetworkDevice,
    /// `RemoveSampleProject1809180800000`: deletes sample users and projects one by one.
    RemoveSampleProject,
    /// `MakeEscalationRuleRespondersUnique1809187100000`: soft-deletes duplicate responders and builds unique indexes.
    MakeEscalationRuleRespondersUnique,
    /// `MergeDuplicateMetricTypesAndAddUniqueName1809188870000`: merges
    /// duplicate `("projectId", "name")` rows in `"MetricType"` (relinking all
    /// referencing foreign keys), then builds its unique index concurrently,
    /// retrying on `23505` if a concurrent writer creates a duplicate in flight.
    MergeDuplicateMetricTypes,
}

/// One historical TypeORM migration bridged directly by `oneuptime migrate`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeMigration {
    /// `migrations.timestamp`.
    pub timestamp: i64,
    /// `migrations.name`.
    pub name: String,
    /// Runs outside a transaction (`CREATE/DROP INDEX CONCURRENTLY`, online FK
    /// validation, or per-table constraint drops).
    pub non_transactional: bool,
    /// Ordered steps that reproduce the TypeORM migration's `up()`.
    pub steps: Vec<BridgeStep>,
}

/// All post-initial → frozen-baseline TypeORM bridge migrations (the 1,387
/// historical migrations through `18.7.6` followed by the 2 post-`18.7.0`
/// migrations), in ascending timestamp order.
pub fn all_bridge_migrations() -> Result<&'static [BridgeMigration], PgError> {
    static ALL: OnceLock<Result<Vec<BridgeMigration>, String>> = OnceLock::new();
    ALL.get_or_init(load_all_bridge_migrations)
        .as_deref()
        .map_err(|err| PgError::InvalidBaseline(err.clone()))
}

fn load_all_bridge_migrations() -> Result<Vec<BridgeMigration>, String> {
    let mut decoder = GzDecoder::new(BRIDGE_ALL_GZ);
    let mut json = String::new();
    decoder
        .read_to_string(&mut json)
        .map_err(|err| format!("failed to decompress typeorm_bridge.json.gz: {err}"))?;
    let mut migrations: Vec<BridgeMigration> = serde_json::from_str(&json)
        .map_err(|err| format!("failed to parse typeorm_bridge.json.gz: {err}"))?;

    for post_18_7 in BRIDGE_TYPEORM_MIGRATIONS {
        let steps = split_statements(post_18_7.sql)
            .into_iter()
            .map(|sql| BridgeStep::Sql { sql })
            .collect();
        migrations.push(BridgeMigration {
            timestamp: post_18_7.timestamp,
            name: post_18_7.name.to_string(),
            non_transactional: post_18_7.non_transactional,
            steps,
        });
    }
    Ok(migrations)
}

/// Applies one [`BridgeMigration`] and records it in `public.migrations` (test helper).
#[cfg(any(test, feature = "testing"))]
pub async fn apply_bridge_migration_for_test(
    conn: &mut PgConnection,
    bridge: &BridgeMigration,
    lock_timeout: Option<Duration>,
) -> Result<(), PgError> {
    apply_one_bridge(conn, bridge, lock_timeout)
        .await
        .map_err(|err| err.error)
}

/// Runs `ensure_index_online` and returns `(is_unique_violation, PgError)` on failure (test helper).
#[cfg(any(test, feature = "testing"))]
pub async fn ensure_index_online_probe_for_test(
    conn: &mut PgConnection,
    migration: &str,
    name: &str,
    quoted_name: &str,
    create_sql: &str,
) -> Result<(), (bool, PgError)> {
    ensure_index_online(conn, migration, name, quoted_name, create_sql)
        .await
        .map_err(|err| (err.is_unique_violation, err.error))
}

/// Applies one [`BridgeMigration`] and records it in `public.migrations`.
pub(crate) async fn apply_one_bridge(
    conn: &mut PgConnection,
    bridge: &BridgeMigration,
    lock_timeout: Option<Duration>,
) -> Result<(), MigrationAttemptError> {
    const RECORD: &str = "INSERT INTO public.migrations (\"timestamp\", name) \
        SELECT $1::bigint, $2::varchar \
        WHERE NOT EXISTS (SELECT 1 FROM public.migrations WHERE name = $2::varchar)";

    if bridge.non_transactional {
        for step in &bridge.steps {
            if let BridgeStep::SkipRemainingIfTableExists { table } = step {
                if public_table_exists(&mut *conn, table).await? {
                    break;
                }
                continue;
            }
            execute_non_transactional_step(conn, &bridge.name, step).await?;
        }
        sqlx::query(RECORD)
            .bind(bridge.timestamp)
            .bind(&bridge.name)
            .execute(&mut *conn)
            .await?;
        return Ok(());
    }

    let mut tx = conn.begin().await?;
    if let Some(lock_timeout) = lock_timeout {
        // A number of milliseconds, never text from outside.
        (&mut *tx)
            .execute(sqlx::AssertSqlSafe(set_local_lock_timeout(lock_timeout)))
            .await?;
    }
    for step in &bridge.steps {
        match step {
            BridgeStep::Sql { sql } => {
                (&mut *tx)
                    .execute(sqlx::AssertSqlSafe(sql.as_str()))
                    .await
                    .map_err(|err| MigrationAttemptError::of_statement(&bridge.name, sql, err))?;
            }
            BridgeStep::SqlParams { sql, params } => {
                execute_sql_params(&mut *tx, &bridge.name, sql, params).await?;
            }
            BridgeStep::SkipRemainingIfTableExists { table } => {
                if public_table_exists(&mut *tx, table).await? {
                    break;
                }
            }
            BridgeStep::MigrateTelemetryServiceToService => {
                migrate_telemetry_service_to_service(&mut tx, &bridge.name).await?;
            }
            BridgeStep::DedupeTelemetryExceptionFingerprint => {
                dedupe_telemetry_exception_fingerprint(&mut tx, &bridge.name).await?;
            }
            BridgeStep::AddInventoryItemProjectEntityKeyIndex => {
                add_inventory_item_project_entity_key_index(&mut tx, &bridge.name).await?;
            }
            BridgeStep::BackfillIncidentCustomFieldVariableKeys => {
                backfill_incident_custom_field_variable_keys(&mut tx, &bridge.name).await?;
            }
            BridgeStep::ConvertLegacyIncidentForms => {
                convert_legacy_incident_forms(&mut tx, &bridge.name).await?;
            }
            BridgeStep::ConvertSecurityCaseValueReferences => {
                convert_security_case_value_references(&mut tx, &bridge.name).await?;
            }
            BridgeStep::BackfillMonitorNetworkDevice => {
                backfill_monitor_network_device(&mut tx, &bridge.name).await?;
            }
            other => {
                return Err(MigrationAttemptError {
                    error: PgError::InvalidBaseline(format!(
                        "transactional bridge migration {} contains non-transactional step {:?}",
                        bridge.name, other
                    )),
                    is_lock_contention: false,
                    is_unique_violation: false,
                });
            }
        }
    }
    sqlx::query(RECORD)
        .bind(bridge.timestamp)
        .bind(&bridge.name)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

async fn execute_non_transactional_step(
    conn: &mut PgConnection,
    migration: &str,
    step: &BridgeStep,
) -> Result<(), MigrationAttemptError> {
    match step {
        BridgeStep::Sql { sql } => {
            (&mut *conn)
                .execute(sqlx::AssertSqlSafe(sql.as_str()))
                .await
                .map_err(|err| MigrationAttemptError::of_statement(migration, sql, err))?;
        }
        BridgeStep::SqlParams { sql, params } => {
            execute_sql_params(&mut *conn, migration, sql, params).await?;
        }
        BridgeStep::LongSql { sql, params } => {
            run_long_statement(conn, migration, sql, params).await?;
        }
        BridgeStep::DropConstraintUnlessOnDelete {
            table,
            constraint_name,
            keep_on_delete,
        } => {
            drop_constraint_unless_on_delete(
                conn,
                migration,
                table,
                constraint_name,
                keep_on_delete,
            )
            .await?;
        }
        BridgeStep::CreateIndex {
            name,
            quoted_name,
            quoted_table: _,
            sql,
        } => {
            ensure_index_online(conn, migration, name, quoted_name, sql).await?;
        }
        BridgeStep::CreateIndexBestEffort {
            sql,
            table,
            name,
            quoted_name,
        } => {
            create_index_best_effort(conn, migration, table, name, quoted_name, sql).await?;
        }
        BridgeStep::DropIndex { sql } => {
            (&mut *conn)
                .execute(sqlx::AssertSqlSafe(sql.as_str()))
                .await
                .map_err(|err| MigrationAttemptError::of_statement(migration, sql, err))?;
        }
        BridgeStep::AddForeignKey {
            table,
            name,
            quoted_name,
            definition,
        } => {
            ensure_foreign_key_online(conn, migration, table, name, quoted_name, definition, false)
                .await?;
        }
        BridgeStep::ReplaceForeignKey {
            table,
            name,
            quoted_name,
            definition,
        } => {
            ensure_foreign_key_online(conn, migration, table, name, quoted_name, definition, true)
                .await?;
        }
        BridgeStep::MergeDuplicateHostsAndAddUniqueHostIdentifier => {
            merge_duplicate_hosts_and_add_unique_host_identifier(conn, migration).await?;
        }
        BridgeStep::RemoveSampleProject => {
            remove_sample_project(conn, migration).await?;
        }
        BridgeStep::MakeEscalationRuleRespondersUnique => {
            make_escalation_rule_responders_unique(conn, migration).await?;
        }
        BridgeStep::MergeDuplicateMetricTypes => {
            merge_duplicate_metric_types_and_index(conn, migration).await?;
        }
        other => {
            return Err(MigrationAttemptError {
                error: PgError::InvalidBaseline(format!(
                    "non-transactional bridge migration {migration} contains transactional-only step {other:?}"
                )),
                is_lock_contention: false,
                is_unique_violation: false,
            });
        }
    }
    Ok(())
}

pub(crate) async fn ensure_index_online(
    conn: &mut PgConnection,
    migration: &str,
    name: &str,
    quoted_name: &str,
    create_sql: &str,
) -> Result<(), MigrationAttemptError> {
    let existing: Option<(bool, bool)> = sqlx::query_as(
        "SELECT i.indisvalid, i.indisready \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         JOIN pg_catalog.pg_index i ON i.indexrelid = c.oid \
         WHERE n.nspname = current_schema() AND c.relname = $1",
    )
    .bind(name)
    .fetch_optional(&mut *conn)
    .await?;

    match existing {
        Some((true, true)) => return Ok(()),
        Some((false, _)) => {
            let drop_sql = format!("DROP INDEX CONCURRENTLY IF EXISTS {quoted_name}");
            (&mut *conn)
                .execute(sqlx::AssertSqlSafe(drop_sql.as_str()))
                .await
                .map_err(|err| MigrationAttemptError::of_statement(migration, &drop_sql, err))?;
        }
        _ => {}
    }

    (&mut *conn)
        .execute(sqlx::AssertSqlSafe(create_sql))
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, create_sql, err))?;
    Ok(())
}

async fn ensure_foreign_key_online(
    conn: &mut PgConnection,
    migration: &str,
    table: &str,
    name: &str,
    quoted_name: &str,
    definition: &str,
    replace_if_different: bool,
) -> Result<(), MigrationAttemptError> {
    let existing: Option<(bool, String, String)> = sqlx::query_as(
        "SELECT con.convalidated, con.confdeltype::text, con.confupdtype::text \
         FROM pg_catalog.pg_constraint con \
         JOIN pg_catalog.pg_class cls ON cls.oid = con.conrelid \
         JOIN pg_catalog.pg_namespace ns ON ns.oid = cls.relnamespace \
         WHERE ns.nspname = current_schema() AND con.conname = $1",
    )
    .bind(name)
    .fetch_optional(&mut *conn)
    .await?;

    let mut needs_validate = true;
    match existing {
        None => {
            let add_sql =
                format!("ALTER TABLE {table} ADD CONSTRAINT {quoted_name} {definition} NOT VALID");
            (&mut *conn)
                .execute(sqlx::AssertSqlSafe(add_sql.as_str()))
                .await
                .map_err(|err| MigrationAttemptError::of_statement(migration, &add_sql, err))?;
        }
        Some((validated, del_type, upd_type)) => {
            if replace_if_different {
                let want_del = referential_action_code(definition, "DELETE");
                let want_upd = referential_action_code(definition, "UPDATE");
                if del_type != want_del || upd_type != want_upd {
                    let replace_sql = format!(
                        "ALTER TABLE {table} DROP CONSTRAINT IF EXISTS {quoted_name}, \
                         ADD CONSTRAINT {quoted_name} {definition} NOT VALID"
                    );
                    (&mut *conn)
                        .execute(sqlx::AssertSqlSafe(replace_sql.as_str()))
                        .await
                        .map_err(|err| {
                            MigrationAttemptError::of_statement(migration, &replace_sql, err)
                        })?;
                } else {
                    needs_validate = !validated;
                }
            } else {
                needs_validate = !validated;
            }
        }
    }

    if needs_validate {
        let validate_sql = format!("ALTER TABLE {table} VALIDATE CONSTRAINT {quoted_name}");
        (&mut *conn)
            .execute(sqlx::AssertSqlSafe(validate_sql.as_str()))
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, &validate_sql, err))?;
    }
    Ok(())
}

/// Maps `ON <event> <action>` in a foreign key definition to `pg_constraint`'s
/// one-letter code (`a`, `r`, `c`, `n`, `d`).
pub(crate) fn referential_action_code(definition: &str, event: &str) -> &'static str {
    let upper = definition.to_ascii_uppercase();
    let needle = format!("ON {event} ");
    let Some(pos) = upper.find(&needle) else {
        return "a";
    };
    let rest = upper[pos + needle.len()..].trim_start();
    if rest.starts_with("SET NULL") {
        "n"
    } else if rest.starts_with("CASCADE") {
        "c"
    } else if rest.starts_with("RESTRICT") {
        "r"
    } else if rest.starts_with("SET DEFAULT") {
        "d"
    } else {
        "a"
    }
}

/// Rust port of `MergeDuplicateMetricTypesAndAddUniqueName1809188870000`.
async fn merge_duplicate_metric_types_and_index(
    conn: &mut PgConnection,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    for attempt in 1..=MAX_METRIC_TYPE_MERGE_ATTEMPTS {
        merge_duplicate_metric_types(conn, migration).await?;
        match ensure_index_online(
            conn,
            migration,
            METRIC_TYPE_UNIQUE_INDEX_NAME,
            METRIC_TYPE_UNIQUE_INDEX_QUOTED,
            METRIC_TYPE_UNIQUE_INDEX_SQL,
        )
        .await
        {
            Ok(()) => return Ok(()),
            Err(err) => {
                if err.is_unique_violation && attempt < MAX_METRIC_TYPE_MERGE_ATTEMPTS {
                    tracing::warn!(
                        attempt = attempt + 1,
                        max_attempts = MAX_METRIC_TYPE_MERGE_ATTEMPTS,
                        "MetricType duplicate created while building unique index; merging again"
                    );
                    continue;
                }
                return Err(err);
            }
        }
    }
    Ok(())
}

struct MetricTypeCopy {
    id: Uuid,
    is_monotonic: Option<bool>,
    aggregation_temporality: Option<String>,
    description: Option<String>,
    unit: Option<String>,
    updated_at: chrono::DateTime<chrono::Utc>,
}

async fn merge_duplicate_metric_types(
    conn: &mut PgConnection,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    let groups: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT \"projectId\", \"name\" \
         FROM \"MetricType\" \
         GROUP BY \"projectId\", \"name\" \
         HAVING COUNT(*) > 1 \
         ORDER BY \"projectId\", \"name\"",
    )
    .fetch_all(&mut *conn)
    .await?;

    if groups.is_empty() {
        return Ok(());
    }

    // Discover every single-column foreign key referencing "MetricType" (e.g. MetricTypeService).
    let referrers: Vec<(String, String)> = sqlx::query_as(
        "SELECT cls.relname::text AS table_name, att.attname::text AS column_name \
         FROM pg_catalog.pg_constraint con \
         JOIN pg_catalog.pg_class cls ON cls.oid = con.conrelid \
         JOIN pg_catalog.pg_namespace ns ON ns.oid = cls.relnamespace \
         JOIN pg_catalog.pg_attribute att \
           ON att.attrelid = con.conrelid AND att.attnum = con.conkey[1] \
         WHERE con.contype = 'f' \
           AND cardinality(con.conkey) = 1 \
           AND con.confrelid = '\"MetricType\"'::regclass \
           AND ns.nspname = current_schema() \
         ORDER BY cls.relname, att.attname",
    )
    .fetch_all(&mut *conn)
    .await?;

    for (project_id, name) in groups {
        let mut tx = conn.begin().await?;
        let rows = sqlx::query(
            "SELECT \"_id\", \"isMonotonic\", \"aggregationTemporality\", \
                    \"description\", \"unit\", \"updatedAt\" \
             FROM \"MetricType\" \
             WHERE \"projectId\" = $1 AND \"name\" = $2 \
             ORDER BY \"createdAt\" ASC, \"_id\" ASC \
             FOR UPDATE",
        )
        .bind(project_id)
        .bind(&name)
        .fetch_all(&mut *tx)
        .await?;

        let copies: Vec<MetricTypeCopy> = rows
            .into_iter()
            .map(|row| -> Result<MetricTypeCopy, sqlx::Error> {
                Ok(MetricTypeCopy {
                    id: row.try_get("_id")?,
                    is_monotonic: row.try_get("isMonotonic")?,
                    aggregation_temporality: row.try_get("aggregationTemporality")?,
                    description: row.try_get("description")?,
                    unit: row.try_get("unit")?,
                    updated_at: row.try_get("updatedAt")?,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        if copies.len() < 2 {
            tx.commit().await?;
            continue;
        }

        let kept = &copies[0];
        let dup_ids: Vec<Uuid> = copies[1..].iter().map(|c| c.id).collect();

        // Latest by (updatedAt DESC, _id DESC) for isMonotonic / aggregationTemporality.
        let mut by_latest: Vec<&MetricTypeCopy> = copies.iter().collect();
        by_latest.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        let latest = by_latest[0];
        let new_is_monotonic = latest.is_monotonic;
        let new_agg_temp = latest.aggregation_temporality.clone();

        let kept_desc_nonempty = kept.description.as_deref().is_some_and(|d| !d.is_empty());
        let new_description = if kept_desc_nonempty {
            kept.description.clone()
        } else {
            by_latest
                .iter()
                .find_map(|c| c.description.as_deref().filter(|d| !d.is_empty()))
                .map(str::to_string)
                .or_else(|| kept.description.clone())
        };

        let kept_unit_nonempty = kept.unit.as_deref().is_some_and(|u| !u.is_empty());
        let new_unit = if kept_unit_nonempty {
            kept.unit.clone()
        } else {
            by_latest
                .iter()
                .find_map(|c| c.unit.as_deref().filter(|u| !u.is_empty()))
                .map(str::to_string)
                .or_else(|| kept.unit.clone())
        };

        sqlx::query(
            "UPDATE \"MetricType\" \
             SET \"isMonotonic\" = $2, \
                 \"aggregationTemporality\" = $3, \
                 \"description\" = $4, \
                 \"unit\" = $5 \
             WHERE \"_id\" = $1",
        )
        .bind(kept.id)
        .bind(new_is_monotonic)
        .bind(&new_agg_temp)
        .bind(&new_description)
        .bind(&new_unit)
        .execute(&mut *tx)
        .await?;

        for (table, column) in &referrers {
            relink_metric_type_referrer(&mut tx, migration, table, column, kept.id, &dup_ids)
                .await?;
        }

        sqlx::query("DELETE FROM \"MetricType\" WHERE \"_id\" = ANY($1)")
            .bind(&dup_ids)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
    }

    Ok(())
}

async fn relink_metric_type_referrer(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    migration: &str,
    table: &str,
    column: &str,
    kept_id: Uuid,
    dup_ids: &[Uuid],
) -> Result<(), MigrationAttemptError> {
    let q_table = format!("\"{}\"", table.replace('"', "\"\""));
    let q_col = format!("\"{}\"", column.replace('"', "\"\""));

    // Find unique indexes on this table that include `column`, so relinking
    // never collides with an existing row on the kept metric type (e.g. MetricTypeService).
    let unique_indexes: Vec<Vec<String>> = sqlx::query_scalar(
        "SELECT ARRAY( \
            SELECT a.attname::text \
            FROM unnest(i.indkey) WITH ORDINALITY AS k(attnum, pos) \
            JOIN pg_catalog.pg_attribute a \
              ON a.attrelid = i.indrelid AND a.attnum = k.attnum \
            ORDER BY k.pos \
         ) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = $1 \
           AND i.indisunique \
           AND i.indexprs IS NULL",
    )
    .bind(table)
    .fetch_all(&mut **tx)
    .await?;

    for idx_cols in unique_indexes {
        if !idx_cols.iter().any(|c| c == column) {
            continue;
        }
        let other_cols: Vec<String> = idx_cols
            .into_iter()
            .filter(|c| c != column)
            .map(|c| format!("\"{}\"", c.replace('"', "\"\"")))
            .collect();

        if other_cols.is_empty() {
            let delete_existing = format!(
                "DELETE FROM {q_table} d WHERE d.{q_col} = ANY($1) \
                 AND EXISTS (SELECT 1 FROM {q_table} k WHERE k.{q_col} = $2)"
            );
            sqlx::query(sqlx::AssertSqlSafe(delete_existing.as_str()))
                .bind(dup_ids)
                .bind(kept_id)
                .execute(&mut **tx)
                .await
                .map_err(|err| {
                    MigrationAttemptError::of_statement(migration, &delete_existing, err)
                })?;
            let dedupe_dups = format!(
                "DELETE FROM {q_table} d WHERE d.{q_col} = ANY($1) \
                 AND d.ctid <> (SELECT MIN(d2.ctid) FROM {q_table} d2 WHERE d2.{q_col} = ANY($1))"
            );
            sqlx::query(sqlx::AssertSqlSafe(dedupe_dups.as_str()))
                .bind(dup_ids)
                .execute(&mut **tx)
                .await
                .map_err(|err| MigrationAttemptError::of_statement(migration, &dedupe_dups, err))?;
        } else {
            let eq_kept = other_cols
                .iter()
                .map(|c| format!("k.{c} IS NOT DISTINCT FROM d.{c}"))
                .collect::<Vec<_>>()
                .join(" AND ");
            let delete_existing = format!(
                "DELETE FROM {q_table} d WHERE d.{q_col} = ANY($1) \
                 AND EXISTS (SELECT 1 FROM {q_table} k WHERE k.{q_col} = $2 AND {eq_kept})"
            );
            sqlx::query(sqlx::AssertSqlSafe(delete_existing.as_str()))
                .bind(dup_ids)
                .bind(kept_id)
                .execute(&mut **tx)
                .await
                .map_err(|err| {
                    MigrationAttemptError::of_statement(migration, &delete_existing, err)
                })?;

            let eq_dup = other_cols
                .iter()
                .map(|c| format!("d2.{c} IS NOT DISTINCT FROM d.{c}"))
                .collect::<Vec<_>>()
                .join(" AND ");
            let dedupe_dups = format!(
                "DELETE FROM {q_table} d WHERE d.{q_col} = ANY($1) \
                 AND d.ctid > (SELECT MIN(d2.ctid) FROM {q_table} d2 WHERE d2.{q_col} = ANY($1) AND {eq_dup})"
            );
            sqlx::query(sqlx::AssertSqlSafe(dedupe_dups.as_str()))
                .bind(dup_ids)
                .execute(&mut **tx)
                .await
                .map_err(|err| MigrationAttemptError::of_statement(migration, &dedupe_dups, err))?;
        }
    }

    let update_sql = format!("UPDATE {q_table} SET {q_col} = $1 WHERE {q_col} = ANY($2)");
    sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
        .bind(kept_id)
        .bind(dup_ids)
        .execute(&mut **tx)
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, &update_sql, err))?;
    Ok(())
}

/// Validates that a bridge migration's statements do not introduce unsafe DDL
/// on pre-existing tables (newly created tables inside a transactional
/// migration are allowed to create their initial indexes/foreign keys).
#[cfg(test)]
pub(crate) fn check_bridge_online_ddl_safety(bridge: &BridgeMigration) -> Vec<String> {
    let mut violations = Vec::new();
    let mut created_tables = std::collections::BTreeSet::new();
    for step in &bridge.steps {
        match step {
            BridgeStep::Sql { sql }
            | BridgeStep::SqlParams { sql, .. }
            | BridgeStep::LongSql { sql, .. } => {
                if let Some(table) = created_table_name(sql) {
                    created_tables.insert(table);
                }
                for violation in crate::validate_online_ddl(sql) {
                    if let Some(target) = altered_or_indexed_table(sql) {
                        if created_tables.contains(&target) {
                            continue;
                        }
                    }
                    violations.push(format!("{}: {}", preview(sql), violation));
                }
            }
            BridgeStep::CreateIndex { sql, .. }
            | BridgeStep::CreateIndexBestEffort { sql, .. }
            | BridgeStep::DropIndex { sql } => {
                for violation in crate::validate_online_ddl(sql) {
                    violations.push(format!("{}: {}", preview(sql), violation));
                }
            }
            BridgeStep::AddForeignKey {
                table,
                quoted_name,
                definition,
                ..
            } => {
                let add = format!(
                    "ALTER TABLE {table} ADD CONSTRAINT {quoted_name} {definition} NOT VALID"
                );
                violations.extend(crate::validate_online_ddl(&add));
            }
            BridgeStep::ReplaceForeignKey {
                table,
                quoted_name,
                definition,
                ..
            } => {
                let replace = format!(
                    "ALTER TABLE {table} DROP CONSTRAINT IF EXISTS {quoted_name}, ADD CONSTRAINT {quoted_name} {definition} NOT VALID"
                );
                violations.extend(crate::validate_online_ddl(&replace));
            }
            BridgeStep::MergeDuplicateMetricTypes => {
                violations.extend(crate::validate_online_ddl(METRIC_TYPE_UNIQUE_INDEX_SQL));
            }
            BridgeStep::SkipRemainingIfTableExists { .. }
            | BridgeStep::DropConstraintUnlessOnDelete { .. }
            | BridgeStep::MigrateTelemetryServiceToService
            | BridgeStep::DedupeTelemetryExceptionFingerprint
            | BridgeStep::AddInventoryItemProjectEntityKeyIndex
            | BridgeStep::BackfillIncidentCustomFieldVariableKeys
            | BridgeStep::ConvertLegacyIncidentForms
            | BridgeStep::MergeDuplicateHostsAndAddUniqueHostIdentifier
            | BridgeStep::ConvertSecurityCaseValueReferences
            | BridgeStep::BackfillMonitorNetworkDevice
            | BridgeStep::RemoveSampleProject
            | BridgeStep::MakeEscalationRuleRespondersUnique => {}
        }
    }
    violations
}

#[cfg(test)]
fn created_table_name(sql: &str) -> Option<String> {
    let trimmed = sql.trim_start();
    let upper = trimmed.to_ascii_uppercase();
    let rest = upper
        .strip_prefix("CREATE TABLE IF NOT EXISTS ")
        .or_else(|| upper.strip_prefix("CREATE TABLE "))?;
    let offset = trimmed.len() - rest.len();
    extract_quoted_table(&trimmed[offset..])
}

#[cfg(test)]
fn altered_or_indexed_table(sql: &str) -> Option<String> {
    let trimmed = sql.trim_start();
    let upper = trimmed.to_ascii_uppercase();
    if let Some(rest) = upper.strip_prefix("ALTER TABLE ") {
        let offset = trimmed.len() - rest.len();
        return extract_quoted_table(&trimmed[offset..]);
    }
    if let Some(pos) = upper.find(" ON ") {
        return extract_quoted_table(&trimmed[pos + 4..]);
    }
    None
}

#[cfg(test)]
fn extract_quoted_table(s: &str) -> Option<String> {
    let s = s.trim_start();
    let s = s.strip_prefix("\"public\".").unwrap_or(s);
    let rest = s.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::baseline::Baseline;
    use std::collections::BTreeSet;

    #[test]
    fn all_1389_bridge_migrations_match_baseline_order_and_18x_are_online_ddl_safe(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let embedded = Baseline::embedded()?;
        let bridges = all_bridge_migrations()?;
        // Every migration in typeorm_migrations.tsv except InitialMigration1717605043663.
        assert_eq!(bridges.len(), embedded.typeorm_migrations().len() - 1);
        assert_eq!(bridges.len(), 1_389);
        assert_eq!(bridges[0].name, "MigrationName1717678334852");
        assert_eq!(
            bridges[bridges.len() - 1].name,
            "AddEnterpriseLicenseCustomerAccess1809353779000"
        );

        let mut last_ts = i64::MIN;
        let mut seen = BTreeSet::new();
        let mut count_18x = 0usize;
        for (idx, bridge) in bridges.iter().enumerate() {
            assert!(
                bridge.timestamp >= last_ts,
                "{} out of timestamp order ({} < {last_ts})",
                bridge.name,
                bridge.timestamp
            );
            last_ts = bridge.timestamp;
            assert!(
                seen.insert(bridge.name.as_str()),
                "duplicate bridge migration {}",
                bridge.name
            );
            let expected = &embedded.typeorm_migrations()[idx + 1];
            assert_eq!(expected.name, bridge.name);
            assert_eq!(expected.timestamp, bridge.timestamp);
            assert!(!bridge.steps.is_empty(), "{} has no steps", bridge.name);

            // Every step must be compatible with the migration's transaction mode.
            for step in &bridge.steps {
                let allowed = if bridge.non_transactional {
                    matches!(
                        step,
                        BridgeStep::Sql { .. }
                            | BridgeStep::SqlParams { .. }
                            | BridgeStep::LongSql { .. }
                            | BridgeStep::SkipRemainingIfTableExists { .. }
                            | BridgeStep::DropConstraintUnlessOnDelete { .. }
                            | BridgeStep::CreateIndex { .. }
                            | BridgeStep::CreateIndexBestEffort { .. }
                            | BridgeStep::DropIndex { .. }
                            | BridgeStep::AddForeignKey { .. }
                            | BridgeStep::ReplaceForeignKey { .. }
                            | BridgeStep::MergeDuplicateHostsAndAddUniqueHostIdentifier
                            | BridgeStep::RemoveSampleProject
                            | BridgeStep::MakeEscalationRuleRespondersUnique
                            | BridgeStep::MergeDuplicateMetricTypes
                    )
                } else {
                    matches!(
                        step,
                        BridgeStep::Sql { .. }
                            | BridgeStep::SqlParams { .. }
                            | BridgeStep::SkipRemainingIfTableExists { .. }
                            | BridgeStep::MigrateTelemetryServiceToService
                            | BridgeStep::DedupeTelemetryExceptionFingerprint
                            | BridgeStep::AddInventoryItemProjectEntityKeyIndex
                            | BridgeStep::BackfillIncidentCustomFieldVariableKeys
                            | BridgeStep::ConvertLegacyIncidentForms
                            | BridgeStep::ConvertSecurityCaseValueReferences
                            | BridgeStep::BackfillMonitorNetworkDevice
                    )
                };
                assert!(
                    allowed,
                    "{} (non_transactional={}) contains incompatible step {:?}",
                    bridge.name, bridge.non_transactional, step
                );
            }

            // All 157 migrations from 18.0.0 onwards must pass OnlineDdl safety.
            if bridge.timestamp >= FIRST_18_0_0_TIMESTAMP {
                count_18x += 1;
                let violations = check_bridge_online_ddl_safety(bridge);
                assert!(
                    violations.is_empty(),
                    "{} violates OnlineDdl safety: {violations:?}",
                    bridge.name
                );
            }
        }
        assert_eq!(count_18x, 157);
        Ok(())
    }

    #[test]
    fn referential_action_codes_match_postgres() {
        assert_eq!(
            referential_action_code(
                r#"FOREIGN KEY ("a") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION"#,
                "DELETE"
            ),
            "n"
        );
        assert_eq!(
            referential_action_code(
                r#"FOREIGN KEY ("a") REFERENCES "User"("_id") ON DELETE CASCADE ON UPDATE RESTRICT"#,
                "DELETE"
            ),
            "c"
        );
        assert_eq!(
            referential_action_code(
                r#"FOREIGN KEY ("a") REFERENCES "User"("_id") ON DELETE CASCADE ON UPDATE RESTRICT"#,
                "UPDATE"
            ),
            "r"
        );
        assert_eq!(
            referential_action_code(r#"FOREIGN KEY ("a") REFERENCES "User"("_id")"#, "DELETE"),
            "a"
        );
    }
}
