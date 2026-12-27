//! Mock-HTTP ClickHouse (and live PostgreSQL) execution tests covering all 18
//! active pre-`17.0.0` ClickHouse data migrations (`migrations_pre17/clickhouse.rs`).

use super::clickhouse::TELEMETRY_TABLES_BEFORE_11;
use super::run_pre17_data_migration;
use crate::migrations_18x::migrations_18x_tests::mock_ch::MockClickHouse;
use crate::migrations_18x::ClickHouseMigrationContext;
use crate::test_support::{allow, migrated, refuse, TestResult};
use chrono::Utc;
use ou_db_ch::{ClickHouseBaseline, ClusterTarget};
use ou_db_pg::milestones::ActivationMilestone;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

const CH_PRE17_MIGRATIONS: &[&str] = &[
    "DropUnusedTelemetryTables",
    "DropPreclusteredAnalyticsBackupTables",
    "ConvertAnalyticsTablesToCluster",
    "AddMetricEntityMinuteAggregateMaterializedViews",
    "MigrateMetricAggregatesToStrictSchema",
    "BackfillAuditLogRootResource",
    "RepairGoogleSecOpsDetectionSeverity",
    "DropTtlOnlyDropPartsFromMixedRetentionTables",
    "RoundTtlToDayOnMixedRetentionTables",
    "MaterializeAttributeValuesIndex",
    "AddIsEntrySpanToSpanTable",
    "RedactPersonalDataInProductAnalyticsPages",
    "ReadHashRoutesInProductAnalyticsEntryPages",
    "ScrubProductAnalyticsAddresses",
    "ScrubSessionReplayAddresses",
    "BackfillTelemetryMilestonesFromClickhouse",
    "ReadWebAppVersionsInProductAnalyticsSessions",
    "KeepProductAnalyticsForTheLongestRetention",
];

#[tokio::test]
async fn pre17_clickhouse_migrations_execute_active_paths_and_strict_schema_convergence(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let baseline = ClickHouseBaseline::embedded()?;
    let target = ClusterTarget::new("oneuptime", "oneuptime", None)?;

    // Missing ClickHouse handle returns an explicit error for every CH migration.
    for &name in CH_PRE17_MIGRATIONS {
        let res = run_pre17_data_migration(name, &pool, "sec", None, None)
            .await
            .ok_or("expected Some")?;
        assert!(res.is_err(), "{name} must require ClickHouse");
    }

    // Seed two projects for BackfillTelemetryMilestonesFromClickhouse.
    let proj_batch = Uuid::new_v4();
    let proj_fallback = Uuid::new_v4();
    for (pid, name, slug) in [
        (proj_batch, "ChBatch", "ch-batch"),
        (proj_fallback, "ChFallback", "ch-fallback"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $3)"#,
        )
        .bind(pid)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    // Stateful mock: flips strict-schema state to converged after ALTER TABLE DROP COLUMN!
    let strict_altered = Arc::new(AtomicUsize::new(0));
    let strict_altered_bg = Arc::clone(&strict_altered);
    let ts_ms = (Utc::now() - chrono::Duration::hours(2)).timestamp_millis();

    let mock_active = MockClickHouse::start(move |_path, sql| {
        if sql.contains("DROP COLUMN IF EXISTS `_id`") {
            strict_altered_bg.fetch_add(1, Ordering::SeqCst);
            return (200, String::new());
        }
        if sql.contains("_preclustered") && sql.contains("FROM system.tables") {
            return (
                200,
                "{\"name\":\"LogItemV3_preclustered\"}\n{\"name\":\"bad;name_preclustered\"}\n"
                    .to_string(),
            );
        }
        if sql.contains("clusterAllReplicas") && sql.contains("system.parts") {
            return (200, "{\"partition\":\"20260615\"}\n".to_string());
        }
        if sql.contains("SELECT create_table_query FROM system.tables") {
            // For MigrateMetricAggregatesToStrictSchema Local tables: before alter has compat setting, after alter converged.
            if sql.contains("MetricItemAggMV1m") || sql.contains("MetricBaselineHourly") {
                if sql.contains("_mv'") {
                    return (
                        200,
                        format!(
                            "{}\n",
                            json!({ "create_table_query": "CREATE MATERIALIZED VIEW x TO y AS SELECT 1" })
                        ),
                    );
                }
                let ddl = if strict_altered_bg.load(Ordering::SeqCst) > 0 && sql.contains("MetricItemAggMV1mLocal") {
                    "CREATE TABLE oneuptime.MetricItemAggMV1mLocal (projectId String) ENGINE = ReplicatedAggregatingMergeTree"
                } else if strict_altered_bg.load(Ordering::SeqCst) == 0 {
                    "CREATE TABLE t (x String) ENGINE = ReplicatedAggregatingMergeTree SETTINGS allow_dimensions_outside_sorting_key = 1"
                } else {
                    "CREATE TABLE t (x String) ENGINE = ReplicatedAggregatingMergeTree"
                };
                return (200, format!("{}\n", json!({ "create_table_query": ddl })));
            }
            // For ConvertAnalyticsTablesToCluster MVs: return drifted DDL (or empty for one MV to hit CREATE branch).
            if sql.contains("RumProductAnalytics") {
                return (200, String::new());
            }
            return (
                200,
                format!(
                    "{}\n",
                    json!({ "create_table_query": "CREATE MATERIALIZED VIEW old_mv TO old_target AS SELECT 1 FROM old_src" })
                ),
            );
        }
        if sql.contains("SELECT name, type FROM system.columns") {
            if sql.contains("AuditLogV2") {
                return (200, "{\"name\":\"resourceType\",\"type\":\"String\"}\n".to_string());
            }
            // MigrateMetricAggregatesToStrictSchema checks columns before & after ALTER.
            if sql.contains("MetricItemAggMV1mLocal") && strict_altered_bg.load(Ordering::SeqCst) == 0 {
                return (
                    200,
                    "{\"name\":\"_id\",\"type\":\"String\"}\n{\"name\":\"retentionDate\",\"type\":\"DateTime\"}\n"
                        .to_string(),
                );
            }
            if sql.contains("MetricItemAggMV1m") || sql.contains("MetricBaselineHourly") {
                return (
                    200,
                    "{\"name\":\"retentionDate\",\"type\":\"SimpleAggregateFunction(max, DateTime)\"}\n"
                        .to_string(),
                );
            }
            return (200, "{\"name\":\"projectId\",\"type\":\"String\"}\n".to_string());
        }
        if sql.contains("SELECT default_kind, default_expression FROM system.columns") {
            return (200, String::new());
        }
        if sql.contains("FROM system.tables") {
            return (200, "{\"found\":1}\n".to_string());
        }
        // BackfillTelemetryMilestonesFromClickhouse: LogItemV3 batch succeeds; SpanItemV3 triggers Code: 158 per-project fallback!
        if sql.contains("FROM oneuptime.SpanItemV3") && sql.contains("GROUP BY projectId") {
            return (
                500,
                "Code: 158. DB::Exception: Limit for rows to read exceeded (TOO_MANY_ROWS)"
                    .to_string(),
            );
        }
        if sql.contains("FROM oneuptime.SpanItemV3") && sql.contains("LIMIT 1") {
            return (200, format!("{{\"firstRowAt\":{ts_ms}}}\n"));
        }
        if sql.contains("toUnixTimestamp64Milli(min(") {
            return (
                200,
                format!(
                    "{}\n{}\n",
                    json!({ "projectId": proj_batch.to_string(), "firstRowAt": ts_ms }),
                    json!({ "projectId": proj_fallback.to_string(), "firstRowAt": ts_ms }),
                ),
            );
        }
        (200, String::new())
    })
    .await?;

    let ctx = ClickHouseMigrationContext {
        client: &mock_active.client,
        baseline,
        target: &target,
    };
    for &name in CH_PRE17_MIGRATIONS {
        run_pre17_data_migration(name, &pool, "sec", Some(ctx), None)
            .await
            .ok_or("expected Some")??;
    }

    let stmts = mock_active.statements();
    assert!(stmts
        .iter()
        .any(|s| s.contains("DROP TABLE IF EXISTS oneuptime.LogItemV3_preclustered")));
    assert!(stmts
        .iter()
        .any(|s| s.contains("INSERT INTO oneuptime.MetricItemAggMV1mByService")));
    assert!(stmts
        .iter()
        .any(|s| s.contains("UPDATE rootResourceType = resourceType")));
    assert!(stmts
        .iter()
        .any(|s| s.contains("MODIFY SETTING materialize_ttl_recalculate_only = 1")));

    // Confirm BackfillTelemetryMilestonesFromClickhouse recorded milestones from both batch and Code: 158 fallback!
    let milestones: Vec<String> = sqlx::query_scalar(
        r#"SELECT "milestone" FROM "ProjectMilestone" WHERE "projectId" = $1 ORDER BY "milestone""#,
    )
    .bind(proj_batch)
    .fetch_all(&pool)
    .await?;
    assert!(milestones.contains(&ActivationMilestone::FirstLogsReceived.as_str().to_string()));
    assert!(milestones.contains(
        &ActivationMilestone::FirstTracesReceived
            .as_str()
            .to_string()
    ));

    Ok(())
}

#[tokio::test]
async fn pre17_clickhouse_migrations_cover_missing_modify_and_error_branches() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let baseline = ClickHouseBaseline::embedded()?;
    let target = ClusterTarget::new("oneuptime", "oneuptime", None)?;

    // 1. Missing tables -> every migration skips cleanly.
    let mock_missing = MockClickHouse::start(|_path, sql| {
        if sql.contains("FROM system.tables") {
            return (200, "{\"found\":0}\n".to_string());
        }
        (200, String::new())
    })
    .await?;
    let ctx_missing = ClickHouseMigrationContext {
        client: &mock_missing.client,
        baseline,
        target: &target,
    };
    for &name in CH_PRE17_MIGRATIONS {
        run_pre17_data_migration(name, &pool, "sec", Some(ctx_missing), None)
            .await
            .ok_or("expected Some")??;
    }

    // 2. AddIsEntrySpanToSpanTable MODIFY COLUMN branch + AddMetricEntityMinuteAggregate empty partitions + ConvertAnalytics aggregate drift deferral.
    let mock_edge = MockClickHouse::start(|_path, sql| {
        if sql.contains("SELECT default_kind, default_expression FROM system.columns") {
            return (
                200,
                "{\"default_kind\":\"DEFAULT\",\"default_expression\":\"0\"}\n".to_string(),
            );
        }
        if sql.contains("clusterAllReplicas") && sql.contains("system.parts") {
            return (200, String::new());
        }
        if sql.contains("SELECT 1 AS present") {
            return (200, String::new());
        }
        if sql.contains("SELECT name, type FROM system.columns") {
            return (
                200,
                "{\"name\":\"valueSumState\",\"type\":\"AggregateFunction(sum, Float32)\"}\n"
                    .to_string(),
            );
        }
        if sql.contains("FROM system.tables") {
            return (200, "{\"found\":1}\n".to_string());
        }
        (200, String::new())
    })
    .await?;
    let ctx_edge = ClickHouseMigrationContext {
        client: &mock_edge.client,
        baseline,
        target: &target,
    };
    for name in [
        "AddIsEntrySpanToSpanTable",
        "AddMetricEntityMinuteAggregateMaterializedViews",
        "ConvertAnalyticsTablesToCluster",
    ] {
        run_pre17_data_migration(name, &pool, "sec", Some(ctx_edge), None)
            .await
            .ok_or("expected Some")??;
    }
    assert!(mock_edge
        .statements()
        .iter()
        .any(|s| s.contains("MODIFY COLUMN `isEntrySpan` DEFAULT")));

    // 3. Error branches: invalid partition id, HTTP 500 on ALTER TABLE.
    let mock_bad_part = MockClickHouse::start(|_path, sql| {
        if sql.contains("FROM system.tables") {
            return (200, "{\"found\":1}\n".to_string());
        }
        if sql.contains("clusterAllReplicas") {
            return (200, "{\"partition\":\"bad-part!\"}\n".to_string());
        }
        (200, String::new())
    })
    .await?;
    let ctx_bad = ClickHouseMigrationContext {
        client: &mock_bad_part.client,
        baseline,
        target: &target,
    };
    assert!(run_pre17_data_migration(
        "AddMetricEntityMinuteAggregateMaterializedViews",
        &pool,
        "sec",
        Some(ctx_bad),
        None
    )
    .await
    .ok_or("expected Some")?
    .is_err());

    let mock_alter_err = MockClickHouse::start(|_path, sql| {
        if sql.contains("FROM system.tables") {
            return (200, "{\"found\":1}\n".to_string());
        }
        if sql.contains("FROM system.columns") {
            return (200, String::new());
        }
        if sql.trim_start().starts_with("ALTER TABLE") {
            return (500, "simulated alter error".to_string());
        }
        (200, String::new())
    })
    .await?;
    let ctx_err = ClickHouseMigrationContext {
        client: &mock_alter_err.client,
        baseline,
        target: &target,
    };
    for name in [
        "DropTtlOnlyDropPartsFromMixedRetentionTables",
        "RoundTtlToDayOnMixedRetentionTables",
        "MaterializeAttributeValuesIndex",
        "AddIsEntrySpanToSpanTable",
        "KeepProductAnalyticsForTheLongestRetention",
        "RepairGoogleSecOpsDetectionSeverity",
        "RedactPersonalDataInProductAnalyticsPages",
        "ScrubProductAnalyticsAddresses",
        "ScrubSessionReplayAddresses",
    ] {
        assert!(
            run_pre17_data_migration(name, &pool, "sec", Some(ctx_err), None)
                .await
                .ok_or("expected Some")?
                .is_err(),
            "expected {name} to fail on ALTER error"
        );
    }

    Ok(())
}

/// An upgrade from before 11.0 gives back the room of the telemetry tables that no release since
/// then reads, whatever becomes of one of them, and touches no table of this release and none that
/// was renamed to be kept.
#[tokio::test]
async fn an_upgrade_gives_back_the_room_of_telemetry_tables_that_nothing_reads_any_more(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let baseline = ClickHouseBaseline::embedded()?;
    let target = ClusterTarget::new("oneuptime", "oneuptime", None)?;
    let clickhouse = MockClickHouse::start(|_path, sql| {
        if sql.contains("oneuptime.LogItemV2 ") {
            return (500, "it is read at the moment".to_string());
        }
        (200, String::new())
    })
    .await?;
    let ctx = ClickHouseMigrationContext {
        client: &clickhouse.client,
        baseline,
        target: &target,
    };
    let name = "DropUnusedTelemetryTables";
    run_pre17_data_migration(name, &pool, "sec", Some(ctx), None)
        .await
        .ok_or("expected Some")??;

    let mut dropped: Vec<String> = Vec::new();
    for sql in clickhouse.statements() {
        let words: Vec<&str> = sql.split_whitespace().collect();
        let ["DROP", "VIEW" | "TABLE", "IF", "EXISTS", name, "ON", "CLUSTER", ..] = words[..]
        else {
            return Err(format!("the step did something else: {sql}").into());
        };
        let name = name.strip_prefix("oneuptime.").ok_or("another database")?;
        assert!(baseline.find_object(name).is_none(), "{name} is in use");
        dropped.push(name.to_string());
    }
    // The view goes before the tables that it reads and fills.
    assert_eq!(
        dropped.first().map(String::as_str),
        Some("MetricItemAggMV1mByHost_mv")
    );
    assert_eq!(dropped[1..], *TELEMETRY_TABLES_BEFORE_11);
    // What the releases before 11.0 kept telemetry in, by the table of the upgrade guide.
    for table in [
        "LogItemV2",
        "MetricItemV2",
        "SpanItemV2",
        "ExceptionItemV2",
        "ProfileItemV2",
        "ProfileSampleItemV2",
        "MonitorLogV2",
        "AuditLogV1",
    ] {
        assert!(dropped.iter().any(|name| name == table), "{table} stays");
    }
    Ok(())
}

#[tokio::test]
async fn pre17_clickhouse_strict_schema_and_milestone_error_branches() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let baseline = ClickHouseBaseline::embedded()?;
    let target = ClusterTarget::new("oneuptime", "oneuptime", None)?;

    let proj = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'ChErr', 'ch-err')"#)
        .bind(proj)
        .execute(&pool)
        .await?;
    // Pre-mark FirstLogsReceived so already_marked skip branch runs!
    sqlx::query(
        r#"INSERT INTO "ProjectMilestone" ("projectId", "milestone", "reachedAt", "wasBackfilled", "version")
           VALUES ($1, $2, now(), true, 1)"#,
    )
    .bind(proj)
    .bind(ActivationMilestone::FirstLogsReceived.as_str())
    .execute(&pool)
    .await?;

    // 1. DropPreclusteredAnalyticsBackupTables error branches + ConvertAnalyticsTablesToCluster HTTP 500 continue.
    let mock_500 = MockClickHouse::start(|_path, _sql| (500, "ch error".to_string())).await?;
    let ctx_500 = ClickHouseMigrationContext {
        client: &mock_500.client,
        baseline,
        target: &target,
    };
    run_pre17_data_migration(
        "DropPreclusteredAnalyticsBackupTables",
        &pool,
        "sec",
        Some(ctx_500),
        None,
    )
    .await
    .ok_or("expected Some")??;
    run_pre17_data_migration(
        "ConvertAnalyticsTablesToCluster",
        &pool,
        "sec",
        Some(ctx_500),
        None,
    )
    .await
    .ok_or("expected Some")??;
    run_pre17_data_migration(
        "BackfillTelemetryMilestonesFromClickhouse",
        &pool,
        "sec",
        Some(ctx_500),
        None,
    )
    .await
    .ok_or("expected Some")??;

    // 2. DropPreclusteredAnalyticsBackupTables DROP failure + AddMetricEntityMinuteAggregate probe non-empty error.
    let mock_drop_fail = MockClickHouse::start(|_path, sql| {
        if sql.contains("_preclustered") && sql.contains("FROM system.tables") {
            return (200, "{\"name\":\"SpanItemV3_preclustered\"}\n".to_string());
        }
        if sql.starts_with("DROP TABLE") {
            return (500, "drop denied".to_string());
        }
        if sql.contains("FROM system.tables") {
            return (200, "{\"found\":1}\n".to_string());
        }
        if sql.contains("clusterAllReplicas") {
            return (200, String::new());
        }
        if sql.contains("SELECT 1 AS present") {
            return (200, "{\"present\":1}\n".to_string());
        }
        (200, String::new())
    })
    .await?;
    let ctx_drop = ClickHouseMigrationContext {
        client: &mock_drop_fail.client,
        baseline,
        target: &target,
    };
    run_pre17_data_migration(
        "DropPreclusteredAnalyticsBackupTables",
        &pool,
        "sec",
        Some(ctx_drop),
        None,
    )
    .await
    .ok_or("expected Some")??;
    assert!(run_pre17_data_migration(
        "AddMetricEntityMinuteAggregateMaterializedViews",
        &pool,
        "sec",
        Some(ctx_drop),
        None
    )
    .await
    .ok_or("expected Some")?
    .is_err());

    // 3. MigrateMetricAggregatesToStrictSchema error branches: bad retentionDate type, missing retentionDate, post-verify failures.
    for case in [
        "missing_ret",
        "bad_ret_type",
        "post_verify_id",
        "post_verify_compat",
    ] {
        let mock = MockClickHouse::start(move |_path, sql| {
            if sql.contains("FROM system.tables") && !sql.contains("create_table_query") {
                return (200, "{\"found\":1}\n".to_string());
            }
            if sql.contains("SELECT create_table_query") {
                let ddl = if case == "post_verify_compat" {
                    "CREATE TABLE t (x String) ENGINE = MergeTree SETTINGS allow_dimensions_outside_sorting_key = 1"
                } else {
                    "CREATE TABLE t (x String) ENGINE = MergeTree"
                };
                return (200, format!("{}\n", json!({ "create_table_query": ddl })));
            }
            if sql.contains("SELECT name, type FROM system.columns") {
                return match case {
                    "missing_ret" => (200, "{\"name\":\"_id\",\"type\":\"String\"}\n".to_string()),
                    "bad_ret_type" => (
                        200,
                        "{\"name\":\"retentionDate\",\"type\":\"String\"}\n".to_string(),
                    ),
                    "post_verify_id" => (
                        200,
                        "{\"name\":\"_id\",\"type\":\"String\"}\n{\"name\":\"retentionDate\",\"type\":\"SimpleAggregateFunction(max, DateTime)\"}\n"
                            .to_string(),
                    ),
                    _ => (
                        200,
                        "{\"name\":\"retentionDate\",\"type\":\"SimpleAggregateFunction(max, DateTime)\"}\n"
                            .to_string(),
                    ),
                };
            }
            (200, String::new())
        })
        .await?;
        let ctx = ClickHouseMigrationContext {
            client: &mock.client,
            baseline,
            target: &target,
        };
        assert!(
            run_pre17_data_migration(
                "MigrateMetricAggregatesToStrictSchema",
                &pool,
                "sec",
                Some(ctx),
                None
            )
            .await
            .ok_or("expected Some")?
            .is_err(),
            "expected strict schema error for {case}"
        );
    }

    // 4. BackfillTelemetryMilestonesFromClickhouse: non-158 error, per-project fallback error, and Profile earlier-ts merge!
    let t_later = (Utc::now() - chrono::Duration::hours(1)).timestamp_millis();
    let t_earlier = (Utc::now() - chrono::Duration::hours(5)).timestamp_millis();
    let mock_ms = MockClickHouse::start(move |_path, sql| {
        if sql.contains("FROM system.tables") {
            return (200, "{\"found\":1}\n".to_string());
        }
        if sql.contains("FROM oneuptime.MetricItemV3") {
            return (500, "Code: 60. UNKNOWN_TABLE".to_string());
        }
        if sql.contains("FROM oneuptime.ExceptionItemV3") && sql.contains("GROUP BY") {
            return (500, "Code: 159. TIMEOUT_EXCEEDED".to_string());
        }
        if sql.contains("FROM oneuptime.ExceptionItemV3") {
            return (500, "per-project fail".to_string());
        }
        if sql.contains("FROM oneuptime.ProfileItemV3") {
            return (
                200,
                format!(
                    "{}\n",
                    json!({ "projectId": proj.to_string(), "firstRowAt": t_later })
                ),
            );
        }
        if sql.contains("FROM oneuptime.ProfileSampleItemV3") {
            return (
                200,
                format!(
                    "{}\n",
                    json!({ "projectId": proj.to_string(), "firstRowAt": t_earlier })
                ),
            );
        }
        (200, String::new())
    })
    .await?;
    let ctx_ms = ClickHouseMigrationContext {
        client: &mock_ms.client,
        baseline,
        target: &target,
    };
    run_pre17_data_migration(
        "BackfillTelemetryMilestonesFromClickhouse",
        &pool,
        "sec",
        Some(ctx_ms),
        None,
    )
    .await
    .ok_or("expected Some")??;

    // Also exercise the ProjectMilestone INSERT error-warning path cleanly.
    sqlx::query(r#"DELETE FROM "ProjectMilestone" WHERE "projectId" = $1"#)
        .bind(proj)
        .execute(&pool)
        .await?;
    refuse(&pool, "ProjectMilestone", "INSERT").await?;
    run_pre17_data_migration(
        "BackfillTelemetryMilestonesFromClickhouse",
        &pool,
        "sec",
        Some(ctx_ms),
        None,
    )
    .await
    .ok_or("expected Some")??;
    allow(&pool, "ProjectMilestone", "INSERT").await?;

    // 5. AddMetricEntityMinuteAggregateMaterializedViews missing target table failure aggregation.
    let mock_missing_tgt = MockClickHouse::start(|_path, sql| {
        if sql.contains("FROM system.tables") {
            let found = usize::from(sql.contains("MetricItemV3'"));
            return (200, format!("{{\"found\":{found}}}\n"));
        }
        if sql.contains("clusterAllReplicas") {
            return (200, "{\"partition\":\"20260615\"}\n".to_string());
        }
        (200, String::new())
    })
    .await?;
    let ctx_mt = ClickHouseMigrationContext {
        client: &mock_missing_tgt.client,
        baseline,
        target: &target,
    };
    assert!(run_pre17_data_migration(
        "AddMetricEntityMinuteAggregateMaterializedViews",
        &pool,
        "sec",
        Some(ctx_mt),
        None
    )
    .await
    .ok_or("expected Some")?
    .is_err());

    // 6. Converged ConvertAnalyticsTablesToCluster (no drift), column-drift MV, already-matching AddIsEntrySpanToSpanTable, and AuditLogV2 columns already present!
    let mock_converged = MockClickHouse::start(|_path, sql| {
        if sql.contains("SELECT default_kind, default_expression FROM system.columns") {
            return (
                200,
                "{\"default_kind\":\"DEFAULT\",\"default_expression\":\"parentSpanId == ''\"}\n"
                    .to_string(),
            );
        }
        if sql.contains("SELECT create_table_query FROM system.tables") {
            let ddl = "CREATE MATERIALIZED VIEW oneuptime.MetricItemAggMV1m_mv TO oneuptime.MetricItemAggMV1mLocal AS SELECT sumState(value), countState(value), minState(value), maxState(value), avgState(value), quantilesBFloat16State(0.5)(value), argMinState(value, time), argMaxState(value, time), uniqState(sessionId), minSimpleState(time), maxSimpleState(time) FROM oneuptime.MetricItemV3Local";
            return (200, format!("{}\n", json!({ "create_table_query": ddl })));
        }
        if sql.contains("SELECT name, type FROM system.columns") {
            if sql.contains("AuditLogV2") {
                return (
                    200,
                    "{\"name\":\"rootResourceType\",\"type\":\"String\"}\n{\"name\":\"rootResourceId\",\"type\":\"String\"}\n"
                        .to_string(),
                );
            }
            if sql.contains("MetricItemAggMV1m_mv") {
                return (
                    200,
                    "{\"name\":\"projectId\",\"type\":\"String\"}\n{\"name\":\"name\",\"type\":\"String\"}\n{\"name\":\"primaryEntityType\",\"type\":\"String\"}\n{\"name\":\"primaryEntityId\",\"type\":\"String\"}\n{\"name\":\"bucketTime\",\"type\":\"DateTime\"}\n{\"name\":\"valueSumState\",\"type\":\"AggregateFunction(sum, Float64)\"}\n{\"name\":\"valueCountState\",\"type\":\"AggregateFunction(count, Float64)\"}\n{\"name\":\"valueMinState\",\"type\":\"AggregateFunction(min, Float64)\"}\n{\"name\":\"valueMaxState\",\"type\":\"AggregateFunction(max, Float64)\"}\n{\"name\":\"retentionDate\",\"type\":\"SimpleAggregateFunction(max, DateTime)\"}\n"
                        .to_string(),
                );
            }
            return (200, "{\"name\":\"projectId\",\"type\":\"String\"}\n".to_string());
        }
        if sql.contains("FROM system.tables") {
            return (200, "{\"found\":1}\n".to_string());
        }
        (200, String::new())
    })
    .await?;
    let ctx_conv = ClickHouseMigrationContext {
        client: &mock_converged.client,
        baseline,
        target: &target,
    };
    for name in [
        "ConvertAnalyticsTablesToCluster",
        "AddIsEntrySpanToSpanTable",
        "BackfillAuditLogRootResource",
    ] {
        run_pre17_data_migration(name, &pool, "sec", Some(ctx_conv), None)
            .await
            .ok_or("expected Some")??;
    }

    Ok(())
}
