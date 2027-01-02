//! Live PostgreSQL integration tests exercising all `#16293` historical TypeORM
//! bridge migration handlers (`bridge_18x`, `bridge_custom`,
//! `bridge_custom/duplicate_hosts`, `bridge_custom/forms_and_cases`) plus
//! regression tests for SQLSTATE `23505` detection (`#16375`) and nullable
//! `TelemetryException.fingerprint` deduplication (`#16376`).

use chrono::{Duration as ChronoDuration, Utc};
use ou_db_pg::bridge_18x::{
    apply_bridge_migration_for_test, ensure_index_online_probe_for_test, BridgeMigration,
    BridgeStep,
};
use ou_db_pg::testing::UnreadableRows;
use ou_db_pg::{backfill_incident_custom_field_variable_keys_on_pool, BridgeSqlParam, PgError};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::{Connection, Executor, PgConnection, PgPool, Row};
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn empty_db() -> Result<Option<(TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
    match TestPgDatabase::create_empty().await? {
        Some(db) => {
            let pool = db.connect().await?;
            Ok(Some((db, pool)))
        }
        None => Ok(None),
    }
}

async fn ensure_migrations_table(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    (&mut *conn)
        .execute(
            r#"CREATE TABLE IF NOT EXISTS public.migrations (
                 id serial PRIMARY KEY,
                 "timestamp" bigint NOT NULL,
                 name character varying NOT NULL
               )"#,
        )
        .await?;
    Ok(())
}

fn bridge(
    timestamp: i64,
    name: &str,
    non_transactional: bool,
    steps: Vec<BridgeStep>,
) -> BridgeMigration {
    BridgeMigration {
        timestamp,
        name: name.to_string(),
        non_transactional,
        steps,
    }
}

async fn seed_project(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let slug = format!("bp-{}", id.simple());
    sqlx::query(r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, $2, $3)"#)
        .bind(id)
        .bind(name)
        .bind(slug)
        .execute(pool)
        .await?;
    Ok(id)
}

#[tokio::test]
async fn bridge_steps_transactional_non_transactional_and_23505_probe() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(empty_db().await?);
    let mut conn = pool.acquire().await?.detach();
    ensure_migrations_table(&mut conn).await?;

    // 1. Transactional steps: Sql, SqlParams (all 5 BridgeSqlParam variants), SkipRemainingIfTableExists
    // (absent -> runs remaining; present -> skips remaining), lock_timeout, and mismatched step error.
    let tx_create = bridge(
        1,
        "TxCreate1",
        false,
        vec![
            BridgeStep::SkipRemainingIfTableExists {
                table: "bridge_items".to_string(),
            },
            BridgeStep::Sql {
                sql: r#"CREATE TABLE "bridge_parent" (id int PRIMARY KEY)"#.to_string(),
            },
            BridgeStep::Sql {
                sql: r#"CREATE TABLE "bridge_items" (
                    id bigint PRIMARY KEY,
                    parent_id int,
                    label text,
                    note text,
                    active boolean NOT NULL,
                    tags text[] NOT NULL
                )"#
                .to_string(),
            },
            BridgeStep::Sql {
                sql: r#"INSERT INTO "bridge_parent" (id) VALUES (1)"#.to_string(),
            },
            BridgeStep::SqlParams {
                sql: r#"INSERT INTO "bridge_items" (id, parent_id, label, note, active, tags)
                        VALUES ($1, 1, $2, $3, $4, $5)"#
                    .to_string(),
                params: vec![
                    BridgeSqlParam::Int(10),
                    BridgeSqlParam::Text("alpha".to_string()),
                    BridgeSqlParam::Null,
                    BridgeSqlParam::Bool(true),
                    BridgeSqlParam::TextArray(vec!["t1".to_string(), "t2".to_string()]),
                ],
            },
        ],
    );
    apply_bridge_migration_for_test(&mut conn, &tx_create, Some(Duration::from_millis(500)))
        .await?;

    // Second run skips remaining because `bridge_items` already exists.
    let tx_skip = bridge(
        2,
        "TxSkip2",
        false,
        vec![
            BridgeStep::SkipRemainingIfTableExists {
                table: "bridge_items".to_string(),
            },
            BridgeStep::Sql {
                sql: "THIS WOULD FAIL IF NOT SKIPPED".to_string(),
            },
        ],
    );
    apply_bridge_migration_for_test(&mut conn, &tx_skip, None).await?;

    // Non-transactional step inside a transactional bridge returns InvalidBaseline.
    let bad_tx = bridge(
        3,
        "BadTx3",
        false,
        vec![BridgeStep::DropIndex {
            sql: r#"DROP INDEX CONCURRENTLY IF EXISTS "idx_nope""#.to_string(),
        }],
    );
    assert!(matches!(
        apply_bridge_migration_for_test(&mut conn, &bad_tx, None).await,
        Err(PgError::InvalidBaseline(_))
    ));

    // 2. Real PostgreSQL SQLSTATE 23505 detection regression (#16375):
    // sqlx::Error::Display omits "23505", so `is_unique_violation` must come from DatabaseError::code().
    sqlx::query(
        r#"INSERT INTO "bridge_items" (id, parent_id, label, note, active, tags)
           VALUES (11, 1, 'alpha', NULL, true, ARRAY['x'])"#,
    )
    .execute(&mut conn)
    .await?;
    let probe_err = ensure_index_online_probe_for_test(
        &mut conn,
        "ProbeUniqueViolation",
        "idx_bridge_items_label_uniq",
        r#""idx_bridge_items_label_uniq""#,
        r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "idx_bridge_items_label_uniq" ON "bridge_items" (label)"#,
    )
    .await
    .err()
    .ok_or("expected unique violation on duplicate label")?;
    assert!(
        probe_err.0,
        "real PostgreSQL 23505 error must set is_unique_violation=true"
    );
    assert!(
        !probe_err.1.to_string().contains("23505"),
        "regression guard: sqlx Display omits 23505, confirming structured code() is required: {}",
        probe_err.1
    );

    // The failed concurrent index build above left an INVALID index behind — perfect to exercise
    // `ensure_index_online`'s INVALID-index drop & rebuild + valid-index skip!
    sqlx::query(r#"DELETE FROM "bridge_items" WHERE id = 11"#)
        .execute(&mut conn)
        .await?;

    // 3. Non-transactional steps: Sql, SqlParams, LongSql (with & without params),
    // SkipRemainingIfTableExists (absent & present), CreateIndex (leftover INVALID -> valid -> skip),
    // CreateIndexBestEffort (missing -> valid, already valid, invalid leftover, failing SQL),
    // DropIndex, AddForeignKey (missing -> validated, already valid, NOT VALID -> validated),
    // ReplaceForeignKey (same action -> skip, different action -> replace),
    // DropConstraintUnlessOnDelete (different -> drop, matching -> keep).
    let non_tx = bridge(
        4,
        "NonTxAll4",
        true,
        vec![
            BridgeStep::SkipRemainingIfTableExists {
                table: "no_such_table".to_string(),
            },
            BridgeStep::Sql {
                sql: r#"UPDATE "bridge_items" SET note = 'updated' WHERE id = 10"#.to_string(),
            },
            BridgeStep::SqlParams {
                sql: r#"UPDATE "bridge_items" SET note = $1 WHERE id = $2"#.to_string(),
                params: vec![BridgeSqlParam::Text("param".to_string()), BridgeSqlParam::Int(10)],
            },
            BridgeStep::LongSql {
                sql: r#"UPDATE "bridge_items" SET active = true WHERE id = 10"#.to_string(),
                params: vec![],
            },
            BridgeStep::LongSql {
                sql: r#"UPDATE "bridge_items" SET note = $1 WHERE id = 10"#.to_string(),
                params: vec![BridgeSqlParam::Text("long-param".to_string())],
            },
            BridgeStep::CreateIndex {
                name: "idx_bridge_items_label_uniq".to_string(),
                quoted_name: r#""idx_bridge_items_label_uniq""#.to_string(),
                quoted_table: r#""bridge_items""#.to_string(),
                sql: r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "idx_bridge_items_label_uniq" ON "bridge_items" (label)"#.to_string(),
            },
            // Second CreateIndex hits the already-valid fast return.
            BridgeStep::CreateIndex {
                name: "idx_bridge_items_label_uniq".to_string(),
                quoted_name: r#""idx_bridge_items_label_uniq""#.to_string(),
                quoted_table: r#""bridge_items""#.to_string(),
                sql: r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "idx_bridge_items_label_uniq" ON "bridge_items" (label)"#.to_string(),
            },
            BridgeStep::CreateIndexBestEffort {
                sql: r#"CREATE INDEX CONCURRENTLY IF NOT EXISTS "idx_bridge_best_effort" ON "bridge_items" (active)"#.to_string(),
                table: r#""bridge_items""#.to_string(),
                name: "idx_bridge_best_effort".to_string(),
                quoted_name: r#""idx_bridge_best_effort""#.to_string(),
            },
            // Second CreateIndexBestEffort hits Valid fast return.
            BridgeStep::CreateIndexBestEffort {
                sql: r#"CREATE INDEX CONCURRENTLY IF NOT EXISTS "idx_bridge_best_effort" ON "bridge_items" (active)"#.to_string(),
                table: r#""bridge_items""#.to_string(),
                name: "idx_bridge_best_effort".to_string(),
                quoted_name: r#""idx_bridge_best_effort""#.to_string(),
            },
            // Best-effort failing build warns & continues without failing migration.
            BridgeStep::CreateIndexBestEffort {
                sql: r#"CREATE INDEX CONCURRENTLY IF NOT EXISTS "idx_bridge_bad" ON "bridge_items" (no_such_col)"#.to_string(),
                table: r#""bridge_items""#.to_string(),
                name: "idx_bridge_bad".to_string(),
                quoted_name: r#""idx_bridge_bad""#.to_string(),
            },
            BridgeStep::DropIndex {
                sql: r#"DROP INDEX CONCURRENTLY IF EXISTS "idx_bridge_best_effort""#.to_string(),
            },
            BridgeStep::AddForeignKey {
                table: r#""bridge_items""#.to_string(),
                name: "FK_bridge_parent".to_string(),
                quoted_name: r#""FK_bridge_parent""#.to_string(),
                definition: r#"FOREIGN KEY (parent_id) REFERENCES "bridge_parent"(id) ON DELETE CASCADE ON UPDATE NO ACTION"#.to_string(),
            },
            // Second AddForeignKey hits already-validated skip.
            BridgeStep::AddForeignKey {
                table: r#""bridge_items""#.to_string(),
                name: "FK_bridge_parent".to_string(),
                quoted_name: r#""FK_bridge_parent""#.to_string(),
                definition: r#"FOREIGN KEY (parent_id) REFERENCES "bridge_parent"(id) ON DELETE CASCADE ON UPDATE NO ACTION"#.to_string(),
            },
            // ReplaceForeignKey with matching actions -> keeps existing.
            BridgeStep::ReplaceForeignKey {
                table: r#""bridge_items""#.to_string(),
                name: "FK_bridge_parent".to_string(),
                quoted_name: r#""FK_bridge_parent""#.to_string(),
                definition: r#"FOREIGN KEY (parent_id) REFERENCES "bridge_parent"(id) ON DELETE CASCADE ON UPDATE NO ACTION"#.to_string(),
            },
            // ReplaceForeignKey with different ON DELETE -> drops & replaces.
            BridgeStep::ReplaceForeignKey {
                table: r#""bridge_items""#.to_string(),
                name: "FK_bridge_parent".to_string(),
                quoted_name: r#""FK_bridge_parent""#.to_string(),
                definition: r#"FOREIGN KEY (parent_id) REFERENCES "bridge_parent"(id) ON DELETE SET NULL ON UPDATE NO ACTION"#.to_string(),
            },
            // DropConstraintUnlessOnDelete matching 'n' -> keeps FK_bridge_parent.
            BridgeStep::DropConstraintUnlessOnDelete {
                table: r#""bridge_items""#.to_string(),
                constraint_name: "FK_bridge_parent".to_string(),
                keep_on_delete: "n".to_string(),
            },
            // DropConstraintUnlessOnDelete non-matching 'c' -> drops FK_bridge_parent.
            BridgeStep::DropConstraintUnlessOnDelete {
                table: r#""bridge_items""#.to_string(),
                constraint_name: "FK_bridge_parent".to_string(),
                keep_on_delete: "c".to_string(),
            },
            // SkipRemainingIfTableExists on present table stops loop cleanly.
            BridgeStep::SkipRemainingIfTableExists {
                table: "bridge_items".to_string(),
            },
            BridgeStep::Sql {
                sql: "THIS WOULD FAIL IF NOT SKIPPED".to_string(),
            },
        ],
    );
    apply_bridge_migration_for_test(&mut conn, &non_tx, None).await?;

    // Exercise CreateIndexBestEffort Invalid leftover drop + invalid step in non-tx bridge.
    sqlx::query(r#"DROP INDEX IF EXISTS "idx_bridge_items_label_uniq""#)
        .execute(&mut conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "bridge_items" (id, parent_id, label, note, active, tags)
           VALUES (12, 1, 'alpha', NULL, true, ARRAY['y'])"#,
    )
    .execute(&mut conn)
    .await?;
    let _ = (&mut conn)
        .execute(
            r#"CREATE UNIQUE INDEX CONCURRENTLY "idx_bridge_best_inv" ON "bridge_items" (label)"#,
        )
        .await;
    // Best-effort fails on duplicate -> cleans up leftover INVALID index & warns without error.
    let be_dup = bridge(
        5,
        "BeDup5",
        true,
        vec![BridgeStep::CreateIndexBestEffort {
            sql: r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "idx_bridge_best_inv" ON "bridge_items" (label)"#.to_string(),
            table: r#""bridge_items""#.to_string(),
            name: "idx_bridge_best_inv".to_string(),
            quoted_name: r#""idx_bridge_best_inv""#.to_string(),
        }],
    );
    apply_bridge_migration_for_test(&mut conn, &be_dup, None).await?;

    let bad_nontx = bridge(
        6,
        "BadNonTx6",
        true,
        vec![BridgeStep::BackfillMonitorNetworkDevice],
    );
    assert!(matches!(
        apply_bridge_migration_for_test(&mut conn, &bad_nontx, None).await,
        Err(PgError::InvalidBaseline(_))
    ));

    let _ = conn.close().await;
    Ok(())
}

#[tokio::test]
async fn bridge_merge_duplicate_metric_types_and_relink_referrers() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, "MetricType Merge Proj").await?;
    let svc1 = Uuid::new_v4();
    let svc2 = Uuid::new_v4();
    for (sid, name) in [(svc1, "svc-1"), (svc2, "svc-2")] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", version, "projectId", name, slug)
               VALUES ($1, 1, $2, $3, $3)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .execute(&pool)
        .await?;
    }

    // Drop the unique index so we can seed duplicate MetricType rows.
    sqlx::query(r#"DROP INDEX IF EXISTS "IDX_ec9ab273ef86103f8d59c2aad7""#)
        .execute(&pool)
        .await?;

    // Add a single-column unique referrer table to cover the `other_cols.is_empty()` branch too.
    sqlx::query(
        r#"CREATE TABLE "MetricTypeSoloRef" (
             "metricTypeId" uuid NOT NULL UNIQUE REFERENCES "MetricType"("_id") ON DELETE CASCADE
           )"#,
    )
    .execute(&pool)
    .await?;

    let kept_id = Uuid::new_v4();
    let dup1_id = Uuid::new_v4();
    let dup2_id = Uuid::new_v4();
    // Written last, by a batch that did not say what kind of metric it is.
    let of_no_kind_id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "MetricType"
           ("_id", version, "projectId", name, description, unit, "isMonotonic", "aggregationTemporality", "createdAt", "updatedAt")
           VALUES
             ($1, 1, $4, 'http.requests', '', '', false, 'Delta', $5, $5),
             ($2, 1, $4, 'http.requests', 'Total HTTP requests', '1', true, 'Cumulative', $6, $7),
             ($3, 1, $4, 'http.requests', 'Older dup', 'ms', false, 'Delta', $7, $6),
             ($8, 1, $4, 'http.requests', NULL, NULL, NULL, NULL, $9, $9)"#,
    )
    .bind(kept_id)
    .bind(dup1_id)
    .bind(dup2_id)
    .bind(project_id)
    .bind(now - ChronoDuration::hours(3))
    .bind(now - ChronoDuration::hours(2))
    .bind(now - ChronoDuration::hours(1))
    .bind(of_no_kind_id)
    .bind(now - ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;

    // Composite unique referrer (MetricTypeService): collision with kept + duplicate between dup1 & dup2!
    sqlx::query(
        r#"INSERT INTO "MetricTypeService" ("metricTypeId", "serviceId")
           VALUES ($1, $4), ($2, $4), ($2, $5), ($3, $5)"#,
    )
    .bind(kept_id)
    .bind(dup1_id)
    .bind(dup2_id)
    .bind(svc1)
    .bind(svc2)
    .execute(&pool)
    .await?;

    // Single-column unique referrer: rows for kept, dup1, dup2.
    sqlx::query(r#"INSERT INTO "MetricTypeSoloRef" ("metricTypeId") VALUES ($1), ($2), ($3)"#)
        .bind(kept_id)
        .bind(dup1_id)
        .bind(dup2_id)
        .execute(&pool)
        .await?;

    let mut conn = pool.acquire().await?.detach();
    let mig = bridge(
        1_809_188_870_000,
        "MergeDuplicateMetricTypesAndAddUniqueName1809188870000",
        true,
        vec![BridgeStep::MergeDuplicateMetricTypes],
    );
    apply_bridge_migration_for_test(&mut conn, &mig, None).await?;

    let row = sqlx::query(
        r#"SELECT "_id", description, unit, "isMonotonic", "aggregationTemporality"
           FROM "MetricType" WHERE "projectId" = $1 AND name = 'http.requests'"#,
    )
    .bind(project_id)
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(row.try_get::<Uuid, _>("_id")?, kept_id);
    assert_eq!(
        row.try_get::<Option<String>, _>("description")?.as_deref(),
        Some("Total HTTP requests")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("unit")?.as_deref(),
        Some("1")
    );
    // Its kind is the newest that is known.
    assert_eq!(row.try_get::<Option<bool>, _>("isMonotonic")?, Some(true));
    assert_eq!(
        row.try_get::<Option<String>, _>("aggregationTemporality")?
            .as_deref(),
        Some("Cumulative")
    );

    let linked_services: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "MetricTypeService" WHERE "metricTypeId" = $1"#,
    )
    .bind(kept_id)
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(linked_services, 2);

    let solo_count: i64 = sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "MetricTypeSoloRef""#)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(solo_count, 1);

    // Idempotent second run (empty duplicate groups + valid unique index).
    apply_bridge_migration_for_test(&mut conn, &mig, None).await?;
    let _ = conn.close().await;
    Ok(())
}

#[tokio::test]
async fn bridge_telemetry_service_exception_fingerprint_nulls_and_inventory_index() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(empty_db().await?);
    let mut conn = pool.acquire().await?.detach();
    ensure_migrations_table(&mut conn).await?;

    // Part A: MigrateTelemetryServiceToService (1767979448478)
    let proj_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();
    let mt_id = Uuid::new_v4();
    (&mut conn)
        .execute(
            r#"CREATE TABLE "Service" (
                 "_id" uuid PRIMARY KEY, "createdAt" timestamptz DEFAULT now(), "updatedAt" timestamptz DEFAULT now(),
                 "deletedAt" timestamptz, version int NOT NULL, "projectId" uuid NOT NULL,
                 name text NOT NULL, slug text NOT NULL, description text,
                 "createdByUserId" uuid, "deletedByUserId" uuid, "serviceColor" text
               );
               CREATE TABLE "ServiceLabel" ("serviceId" uuid NOT NULL, "labelId" uuid NOT NULL, PRIMARY KEY ("serviceId", "labelId"));
               CREATE TABLE "TelemetryService" (
                 "_id" uuid PRIMARY KEY, "createdAt" timestamptz DEFAULT now(), "updatedAt" timestamptz DEFAULT now(),
                 "deletedAt" timestamptz, version int NOT NULL, "projectId" uuid NOT NULL,
                 name text NOT NULL, slug text NOT NULL, description text,
                 "createdByUserId" uuid, "deletedByUserId" uuid, "serviceColor" text,
                 "retainTelemetryDataForDays" int DEFAULT 15
               );
               CREATE TABLE "TelemetryServiceLabel" ("telemetryServiceId" uuid NOT NULL, "labelId" uuid NOT NULL);
               CREATE TABLE "MetricType" ("_id" uuid PRIMARY KEY);
               CREATE TABLE "MetricTypeTelemetryService" ("metricTypeId" uuid NOT NULL, "telemetryServiceId" uuid NOT NULL);
               CREATE TABLE "TelemetryException" (
                 "_id" uuid PRIMARY KEY, "projectId" uuid, "telemetryServiceId" uuid,
                 fingerprint varchar(100), "lastSeenAt" timestamptz
               );
               CREATE TABLE "TelemetryUsageBilling" ("_id" uuid PRIMARY KEY, "telemetryServiceId" uuid);
               CREATE TABLE "OnCallDutyPolicyScheduleLayer" ("_id" uuid PRIMARY KEY, rotation jsonb, "restrictionTimes" jsonb);
               CREATE TABLE "InventoryItem" ("_id" uuid PRIMARY KEY, "projectId" uuid NOT NULL, "entityKey" text NOT NULL);"#,
        )
        .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryService" ("_id", version, "projectId", name, slug, "retainTelemetryDataForDays")
           VALUES ($1, 1, $2, 'LegacySvc', 'legacy-svc', 30)"#,
    )
    .bind(svc_id)
    .bind(proj_id)
    .execute(&mut conn)
    .await?;
    sqlx::query(r#"INSERT INTO "TelemetryServiceLabel" VALUES ($1, $2)"#)
        .bind(svc_id)
        .bind(label_id)
        .execute(&mut conn)
        .await?;
    sqlx::query(r#"INSERT INTO "MetricType" VALUES ($1)"#)
        .bind(mt_id)
        .execute(&mut conn)
        .await?;
    sqlx::query(r#"INSERT INTO "MetricTypeTelemetryService" VALUES ($1, $2)"#)
        .bind(mt_id)
        .bind(svc_id)
        .execute(&mut conn)
        .await?;

    apply_bridge_migration_for_test(
        &mut conn,
        &bridge(
            1_767_979_448_478,
            "MigrationName1767979448478",
            false,
            vec![BridgeStep::MigrateTelemetryServiceToService],
        ),
        None,
    )
    .await?;
    let moved_svc: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "Service" WHERE "_id" = $1"#)
            .bind(svc_id)
            .fetch_one(&mut conn)
            .await?;
    assert_eq!(moved_svc, 1);

    // Part B: DedupeTelemetryExceptionFingerprint (1779879993421) — regression test for #16376!
    // Seed TWO rows with fingerprint = NULL (must NOT crash with UnexpectedNullError!),
    // TWO duplicate rows with non-null fingerprint = 'fp-dup' (older deleted, newer kept),
    // and ONE unique row 'fp-unique'.
    let now = Utc::now();
    let keep_dup = Uuid::new_v4();
    for (id, fp, seen) in [
        (Uuid::new_v4(), None, now - ChronoDuration::hours(2)),
        (Uuid::new_v4(), None, now - ChronoDuration::hours(1)),
        (
            Uuid::new_v4(),
            Some("fp-dup"),
            now - ChronoDuration::hours(3),
        ),
        (keep_dup, Some("fp-dup"), now),
        (Uuid::new_v4(), Some("fp-unique"), now),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException" ("_id", "projectId", "serviceId", fingerprint, "lastSeenAt")
               VALUES ($1, $2, $3, $4, $5)"#,
        )
        .bind(id)
        .bind(proj_id)
        .bind(svc_id)
        .bind(fp)
        .bind(seen)
        .execute(&mut conn)
        .await?;
    }
    apply_bridge_migration_for_test(
        &mut conn,
        &bridge(
            1_779_879_993_421,
            "MigrationName1779879993421",
            false,
            vec![BridgeStep::DedupeTelemetryExceptionFingerprint],
        ),
        None,
    )
    .await?;
    let null_fp_rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "TelemetryException" WHERE fingerprint IS NULL"#,
    )
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(
        null_fp_rows, 2,
        "NULL fingerprint rows must be preserved without crashing"
    );
    let dup_survivor: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "TelemetryException" WHERE fingerprint = 'fp-dup'"#,
    )
    .fetch_all(&mut conn)
    .await?;
    assert_eq!(dup_survivor, vec![keep_dup]);

    // Part C: AddInventoryItemProjectEntityKeyIndex (1795200000000)
    // Exercise unanalyzed table (reltuples = -1 -> COUNT(*) fallback), valid-index fast skip,
    // and leftover INVALID index drop + analyzed table (relpages > 0) rebuild!
    sqlx::query(
        r#"INSERT INTO "InventoryItem" ("_id", "projectId", "entityKey")
           VALUES ($1, $2, 'host:a'), ($3, $2, 'host:a')"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_id)
    .bind(Uuid::new_v4())
    .execute(&mut conn)
    .await?;
    // Create an INVALID index with the target name via failing concurrent unique index build.
    let _ = (&mut conn)
        .execute(
            r#"CREATE UNIQUE INDEX CONCURRENTLY "IDX_INVENTORY_ITEM_PROJECT_ENTITY_KEY"
               ON "InventoryItem" ("projectId", "entityKey")"#,
        )
        .await;
    let inv_mig = bridge(
        1_795_200_000_000,
        "AddInventoryItemProjectEntityKeyIndex1795200000000",
        false,
        vec![BridgeStep::AddInventoryItemProjectEntityKeyIndex],
    );
    apply_bridge_migration_for_test(&mut conn, &inv_mig, None).await?;
    // Second run hits valid-index fast return.
    apply_bridge_migration_for_test(&mut conn, &inv_mig, None).await?;
    // Drop, ANALYZE so relpages > 0, and rebuild via pg_class estimate branch.
    (&mut conn)
        .execute(r#"DROP INDEX "IDX_INVENTORY_ITEM_PROJECT_ENTITY_KEY"; ANALYZE "InventoryItem""#)
        .await?;
    apply_bridge_migration_for_test(&mut conn, &inv_mig, None).await?;

    let _ = conn.close().await;
    Ok(())
}

#[tokio::test]
async fn bridge_backfill_monitor_network_device_remove_sample_and_escalation_responders(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, "Bridge Custom Misc Proj").await?;
    let mut conn = pool.acquire().await?.detach();

    // Part A: BackfillMonitorNetworkDevice (1809163100000)
    (&mut conn)
        .execute(
            r#"CREATE OR REPLACE FUNCTION "monitor_network_device_ids_1809163000000"(steps jsonb)
               RETURNS SETOF uuid LANGUAGE sql IMMUTABLE AS $$
                 SELECT (elem->>'deviceId')::uuid
                   FROM jsonb_array_elements(COALESCE(steps, '[]'::jsonb)) elem
                  WHERE elem ? 'deviceId'
               $$"#,
        )
        .await?;
    // First run with 0 monitors hits empty page return.
    let backfill_mig = bridge(
        1_809_163_100_000,
        "BackfillMonitorNetworkDevice1809163100000",
        false,
        vec![BridgeStep::BackfillMonitorNetworkDevice],
    );
    apply_bridge_migration_for_test(&mut conn, &backfill_mig, None).await?;

    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", version, "projectId", name, slug, color, priority)
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(&mut conn)
    .await?;
    let device_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", version, "projectId", name, slug, hostname)
           VALUES ($1, 1, $2, 'Core Switch', 'core-switch', '10.0.0.1')"#,
    )
    .bind(device_id)
    .bind(project_id)
    .execute(&mut conn)
    .await?;
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, 'Net Mon', 'net-mon', 'Network Device', $3, $4::jsonb)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(status_id)
    .bind(json!([{ "deviceId": device_id.to_string() }]))
    .execute(&mut conn)
    .await?;
    apply_bridge_migration_for_test(&mut conn, &backfill_mig, None).await?;
    let linked: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "MonitorNetworkDevice"
           WHERE "monitorId" = $1 AND "networkDeviceId" = $2"#,
    )
    .bind(monitor_id)
    .bind(device_id)
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(linked, 1);

    // Part B: RemoveSampleProject (1809180800000) — both absent-column and present-column paths.
    let remove_sample_mig = bridge(
        1_809_180_800_000,
        "RemoveSampleProject1809180800000",
        true,
        vec![BridgeStep::RemoveSampleProject],
    );
    apply_bridge_migration_for_test(&mut conn, &remove_sample_mig, None).await?;

    (&mut conn)
        .execute(
            r#"ALTER TABLE "User" ADD COLUMN IF NOT EXISTS "sampleProjectId" uuid;
               ALTER TABLE "Project" ADD COLUMN IF NOT EXISTS "isSampleProject" boolean DEFAULT false;"#,
        )
        .await?;
    let sample_proj = seed_project(&pool, "Sample Project").await?;
    let sample_user = Uuid::new_v4();
    sqlx::query(r#"UPDATE "Project" SET "isSampleProject" = true WHERE "_id" = $1"#)
        .bind(sample_proj)
        .execute(&mut conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", version, email, slug, "sampleProjectId")
           VALUES ($1, 1, 'sample@test.local', 'sample-user', $2)"#,
    )
    .bind(sample_user)
    .bind(sample_proj)
    .execute(&mut conn)
    .await?;
    apply_bridge_migration_for_test(&mut conn, &remove_sample_mig, None).await?;
    let left_sample: i64 = sqlx::query_scalar(
        r#"SELECT (SELECT COUNT(*) FROM "User" WHERE "_id" = $1)
                + (SELECT COUNT(*) FROM "Project" WHERE "_id" = $2)"#,
    )
    .bind(sample_user)
    .bind(sample_proj)
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(left_sample, 0);

    // Part C: MakeEscalationRuleRespondersUnique (1809187100000)
    for idx in [
        "IDX_OnCallDutyPolicyEscalationRuleSchedule_rule_schedule",
        "IDX_OnCallDutyPolicyEscalationRuleTeam_rule_team",
        "IDX_OnCallDutyPolicyEscalationRuleUser_rule_user",
    ] {
        (&mut conn)
            .execute(sqlx::AssertSqlSafe(format!(
                r#"DROP INDEX IF EXISTS "{idx}""#
            )))
            .await?;
    }
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let sched_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", version, email, slug) VALUES ($1, 1, 'esc@test.local', 'esc-u')"#)
        .bind(user_id)
        .execute(&mut conn)
        .await?;
    sqlx::query(r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug) VALUES ($1, 1, $2, 'T', 't-esc')"#)
        .bind(team_id)
        .bind(project_id)
        .execute(&mut conn)
        .await?;
    sqlx::query(r#"INSERT INTO "OnCallDutyPolicy" ("_id", version, "projectId", name, slug) VALUES ($1, 1, $2, 'P', 'p-esc')"#)
        .bind(policy_id)
        .bind(project_id)
        .execute(&mut conn)
        .await?;
    sqlx::query(r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", version, "projectId", name, slug) VALUES ($1, 1, $2, 'S', 's-esc')"#)
        .bind(sched_id)
        .bind(project_id)
        .execute(&mut conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", version, "projectId", "onCallDutyPolicyId", name, "order")
           VALUES ($1, 1, $2, $3, 'Rule 1', 1)"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(policy_id)
    .execute(&mut conn)
    .await?;

    // Insert 2 duplicates into each of the 3 responder tables.
    for _ in 0..2 {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule"
               ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId", "pageNextInRotation")
               VALUES ($1, 1, $2, $3, $4, $5, false)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(policy_id)
        .bind(rule_id)
        .bind(sched_id)
        .execute(&mut conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyEscalationRuleTeam"
               ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "teamId")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(policy_id)
        .bind(rule_id)
        .bind(team_id)
        .execute(&mut conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser"
               ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(policy_id)
        .bind(rule_id)
        .bind(user_id)
        .execute(&mut conn)
        .await?;
    }

    apply_bridge_migration_for_test(
        &mut conn,
        &bridge(
            1_809_187_100_000,
            "MakeEscalationRuleRespondersUnique1809187100000",
            true,
            vec![BridgeStep::MakeEscalationRuleRespondersUnique],
        ),
        None,
    )
    .await?;

    for table in [
        "OnCallDutyPolicyEscalationRuleSchedule",
        "OnCallDutyPolicyEscalationRuleTeam",
        "OnCallDutyPolicyEscalationRuleUser",
    ] {
        let live: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*)::bigint FROM "{table}" WHERE "deletedAt" IS NULL"#
        )))
        .fetch_one(&mut conn)
        .await?;
        assert_eq!(live, 1, "{table} should keep exactly 1 live row");
    }

    let _ = conn.close().await;
    Ok(())
}

#[tokio::test]
async fn bridge_forms_custom_fields_and_legacy_incident_forms() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, "Forms And Cases Proj").await?;

    // Part A: BackfillIncidentCustomFieldVariableKeys (both pool helper & bridge step)
    let cf1 = Uuid::new_v4();
    let cf2 = Uuid::new_v4();
    let cf3 = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "IncidentCustomField" ("_id", version, "projectId", name, description, "variableKey", "sortOrder", "createdAt")
           VALUES
             ($1, 1, $4, 'Customer Impact', 'How many users', NULL, 1, $5),
             ($2, 1, $4, 'Customer Impact', '', NULL, 2, $6),
             ($3, 1, $4, 'Pre Set', 'Already keyed', 'pre_set', 3, $7)"#,
    )
    .bind(cf1)
    .bind(cf2)
    .bind(cf3)
    .bind(project_id)
    .bind(now - ChronoDuration::seconds(30))
    .bind(now - ChronoDuration::seconds(20))
    .bind(now - ChronoDuration::seconds(10))
    .execute(&pool)
    .await?;

    backfill_incident_custom_field_variable_keys_on_pool(
        &pool,
        "BackfillIncidentCustomFieldVariableKeys",
    )
    .await?;
    let keys: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "variableKey" FROM "IncidentCustomField" WHERE "projectId" = $1 ORDER BY "sortOrder""#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(keys[0].1.as_deref(), Some("customer_impact"));
    assert_eq!(keys[1].1.as_deref(), Some("customer_impact_2"));
    assert_eq!(keys[2].1.as_deref(), Some("pre_set"));

    let mut conn = pool.acquire().await?.detach();
    apply_bridge_migration_for_test(
        &mut conn,
        &bridge(
            1_795_800_000_000,
            "AddIncidentCustomFieldCreateAndNotificationSettings1795800000000",
            false,
            vec![BridgeStep::BackfillIncidentCustomFieldVariableKeys],
        ),
        None,
    )
    .await?;

    // Part B: ConvertLegacyIncidentForms (1797400000000)
    (&mut conn)
        .execute(
            r#"CREATE TABLE "IncidentForm" (
                 "_id" uuid PRIMARY KEY,
                 "createdAt" timestamptz DEFAULT now() NOT NULL,
                 "updatedAt" timestamptz DEFAULT now() NOT NULL,
                 version int NOT NULL,
                 "projectId" uuid NOT NULL,
                 name text NOT NULL,
                 description text,
                 "isEnabled" boolean NOT NULL,
                 "shareKey" uuid NOT NULL,
                 "incidentSeverityId" uuid,
                 "allowReporterToChooseSeverity" boolean,
                 "incidentTemplateId" uuid,
                 "descriptionSetting" text,
                 "customFieldSettings" jsonb,
                 "isReporterDetailsRequired" boolean,
                 "successMessage" text,
                 "ipWhitelist" text,
                 "createdByUserId" uuid
               )"#,
        )
        .await?;
    // Empty IncidentForm early return.
    let forms_mig = bridge(
        1_797_400_000_000,
        "MigrateIncidentFormsToForms1797400000000",
        false,
        vec![BridgeStep::ConvertLegacyIncidentForms],
    );
    apply_bridge_migration_for_test(&mut conn, &forms_mig, None).await?;

    let sev_id = Uuid::new_v4();
    let tpl_id = Uuid::new_v4();
    let form1_id = Uuid::new_v4();
    let form2_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentForm"
           ("_id", version, "projectId", name, description, "isEnabled", "shareKey",
            "incidentSeverityId", "allowReporterToChooseSeverity", "incidentTemplateId",
            "descriptionSetting", "customFieldSettings", "isReporterDetailsRequired")
           VALUES
             ($1, 1, $3, 'Public Outage Form', 'Report outages', true, $4,
              $5, true, $6, 'Required', $7::jsonb, true),
             ($2, 1, $3, 'Minimal Form', NULL, false, $8,
              NULL, false, NULL, 'Hidden', $9::jsonb, false)"#,
    )
    .bind(form1_id)
    .bind(form2_id)
    .bind(project_id)
    .bind(Uuid::new_v4())
    .bind(sev_id)
    .bind(tpl_id)
    .bind(json!({ "customer_impact": "Required", "customer_impact_2": "Optional", "pre_set": "Hidden" }))
    .bind(Uuid::new_v4())
    .bind(json!(r#"{"customer_impact":"Optional"}"#))
    .execute(&mut conn)
    .await?;
    let unreadable = UnreadableRows::beside(&pool).await?;

    apply_bridge_migration_for_test(&mut conn, &forms_mig, None).await?;
    let converted_forms: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "Form" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&mut conn)
            .await?;
    assert_eq!(converted_forms, 2);
    // The migration drops the old table next: a form whose settings cannot be read is kept too.
    let left_out: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncidentForm" WHERE "_id" NOT IN (SELECT "_id" FROM "Form")"#,
    )
    .fetch_all(&mut conn)
    .await?;
    assert_eq!(left_out, Vec::<Uuid>::new());
    assert_eq!(unreadable.lost(&pool).await?, Vec::<String>::new());

    let _ = conn.close().await;
    Ok(())
}

#[tokio::test]
async fn bridge_security_case_value_references_live_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, "Security Case Refs Proj").await?;
    let mut conn = pool.acquire().await?.detach();

    // Part C: ConvertSecurityCaseValueReferences (1807200000000)
    let prio_crit = Uuid::new_v4();
    let prio_high = Uuid::new_v4();
    let prio_med = Uuid::new_v4();
    let prio_low = Uuid::new_v4();
    let prio_info = Uuid::new_v4();
    for (idx, (id, name, flags)) in [
        (prio_crit, "Critical", (true, false, false, false, false)),
        (prio_high, "High", (false, true, false, false, false)),
        (prio_med, "Medium", (false, false, true, false, false)),
        (prio_low, "Low", (false, false, false, true, false)),
        (
            prio_info,
            "Informational",
            (false, false, false, false, true),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "SecurityCasePriority"
               ("_id", version, "projectId", name, slug, color, "order",
                "isCriticalPriority", "isHighPriority", "isMediumPriority", "isLowPriority", "isInformationalPriority")
               VALUES ($1, 1, $2, $3, $4, '#ff0000', $5, $6, $7, $8, $9, $10)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(name.to_ascii_lowercase())
        .bind((idx + 1) as i32)
        .bind(flags.0)
        .bind(flags.1)
        .bind(flags.2)
        .bind(flags.3)
        .bind(flags.4)
        .execute(&mut conn)
        .await?;
    }

    let st_new = Uuid::new_v4();
    let st_inv = Uuid::new_v4();
    let st_cont = Uuid::new_v4();
    let st_closed = Uuid::new_v4();
    for (idx, (id, name, flags)) in [
        (st_new, "New", (true, false, false, false)),
        (st_inv, "Investigating", (false, true, false, false)),
        (st_cont, "Contained", (false, false, true, false)),
        (st_closed, "Closed", (false, false, false, true)),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "SecurityCaseStatus"
               ("_id", version, "projectId", name, slug, color, "order",
                "isNewStatus", "isAcknowledgedStatus", "isContainedStatus", "isClosedStatus")
               VALUES ($1, 1, $2, $3, $4, '#0000ff', $5, $6, $7, $8, $9)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(name.to_ascii_lowercase())
        .bind((idx + 1) as i32)
        .bind(flags.0)
        .bind(flags.1)
        .bind(flags.2)
        .bind(flags.3)
        .execute(&mut conn)
        .await?;
    }

    let sec_case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", version, "projectId", title, "securityCaseStatusId", "securityCasePriorityId")
           VALUES ($1, 1, $2, 'Test Case', $3, $4)"#,
    )
    .bind(sec_case_id)
    .bind(project_id)
    .bind(st_new)
    .bind(prio_crit)
    .execute(&mut conn)
    .await?;

    let playbook_steps = json!([
        { "action": "Set Case Priority", "config": { "priority": "Critical" } },
        { "action": "Set Case Status", "config": { "status": "Investigating" } },
        { "action": "Check Threat Intel", "config": { "raisePriorityTo": "High" } },
        { "action": "NoOp", "config": { "x": 1 } }
    ]);
    let pb_id = Uuid::new_v4();
    let pbr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybook" ("_id", version, "projectId", name, steps)
           VALUES ($1, 1, $2, 'Triage PB', $3::jsonb)"#,
    )
    .bind(pb_id)
    .bind(project_id)
    .bind(&playbook_steps)
    .execute(&mut conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" ("_id", version, "projectId", "securityCaseId", steps)
           VALUES ($1, 1, $2, $3, $4::jsonb)"#,
    )
    .bind(pbr_id)
    .bind(project_id)
    .bind(sec_case_id)
    .bind(&playbook_steps)
    .execute(&mut conn)
    .await?;

    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule"
           ("_id", version, "projectId", name, "notificationRule", "eventType", "workspaceType")
           VALUES ($1, 1, $2, 'Case Alert', $3::jsonb, 'Security Case', 'Slack')"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(json!({
        "filters": [
            { "checkOn": "Security Case Priority", "value": ["Critical", "High"] },
            { "checkOn": "Security Case Status", "value": "Contained" },
            { "checkOn": "Other", "value": "keep" }
        ]
    }))
    .execute(&mut conn)
    .await?;

    let view_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TableView" ("_id", version, "projectId", name, "tableId", query, sort)
           VALUES ($1, 1, $2, 'Open Cases', 'security-cases-table', $3::jsonb, $4::jsonb)"#,
    )
    .bind(view_id)
    .bind(project_id)
    .bind(json!({ "priority": "High", "status": { "value": ["New", "Investigating"] } }))
    .bind(json!({ "priority": "ASC", "createdAt": "DESC" }))
    .execute(&mut conn)
    .await?;
    let unreadable = UnreadableRows::beside(&pool).await?;

    apply_bridge_migration_for_test(
        &mut conn,
        &bridge(
            1_807_200_000_000,
            "AddSecurityCasePrioritiesAndStatuses1807200000000",
            false,
            vec![BridgeStep::ConvertSecurityCaseValueReferences],
        ),
        None,
    )
    .await?;
    assert_eq!(unreadable.lost(&pool).await?, Vec::<String>::new());

    let new_pb_steps: Value =
        sqlx::query_scalar(r#"SELECT steps FROM "SecurityPlaybook" WHERE "_id" = $1"#)
            .bind(pb_id)
            .fetch_one(&mut conn)
            .await?;
    assert_eq!(
        new_pb_steps[0]["config"]["priorityId"],
        json!(prio_crit.to_string())
    );
    assert_eq!(
        new_pb_steps[1]["config"]["statusId"],
        json!(st_inv.to_string())
    );
    assert_eq!(
        new_pb_steps[2]["config"]["raisePriorityToId"],
        json!(prio_high.to_string())
    );

    let new_rule: Value = sqlx::query_scalar(
        r#"SELECT "notificationRule" FROM "WorkspaceNotificationRule" WHERE "_id" = $1"#,
    )
    .bind(rule_id)
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(
        new_rule["filters"][0]["value"],
        json!([prio_crit.to_string(), prio_high.to_string()])
    );
    assert_eq!(new_rule["filters"][1]["value"], json!(st_cont.to_string()));

    let (view_q, view_s): (Value, Value) =
        sqlx::query_as(r#"SELECT query, sort FROM "TableView" WHERE "_id" = $1"#)
            .bind(view_id)
            .fetch_one(&mut conn)
            .await?;
    assert_eq!(
        view_q["securityCasePriorityId"],
        json!(prio_high.to_string())
    );
    assert_eq!(
        view_q["securityCaseStatusId"]["value"],
        json!([st_new.to_string(), st_inv.to_string()])
    );
    assert!(view_s.get("priority").is_none());

    let _ = conn.close().await;
    Ok(())
}

struct SeededExceptionTwins {
    exc1_kept: Uuid,
    exc1_member: Uuid,
    act_id: Uuid,
    exc2_survivor: Uuid,
    exc2_twin_survivor: Uuid,
    exc3_kept: Uuid,
}

async fn seed_duplicate_host_exception_twins(
    conn: &mut PgConnection,
    project_id: Uuid,
    user_id: Uuid,
    host_kept: Uuid,
    host_dup: Uuid,
    times: (
        chrono::DateTime<Utc>,
        chrono::DateTime<Utc>,
        chrono::DateTime<Utc>,
    ),
) -> Result<SeededExceptionTwins, sqlx::Error> {
    let (t1, t2, t3) = times;
    // Twin Pair 1: kept is resolved with ai errorClass; twin is newer & unresolved with manual
    // errorClass + child TelemetryExceptionActivity -> kept reopened, counts summed, activity moved!
    let exc1_kept = Uuid::new_v4();
    let exc1_twin = Uuid::new_v4();
    let exc1_member = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException"
           ("_id", version, "projectId", "primaryEntityId", fingerprint, message,
            "occuranceCount", "firstSeenAt", "lastSeenAt", "firstSeenInRelease", "lastSeenInRelease",
            "isResolved", "markedAsResolvedAt", "markedAsResolvedByUserId",
            "errorClass", "errorClassSource", unhandled)
           VALUES
             ($1, 1, $4, $5, 'fp-twin-1', NULL,
              5, $7, $7, '1.0.0', '1.0.0', true, $7, $9, 'timeout', 'ai', false),
             ($2, 1, $4, $6, 'fp-twin-1', 'NPE in worker',
              10, $10, $8, '0.9.0', '1.1.0', false, NULL, NULL, 'network', 'manual', true),
             ($3, 1, $4, $6, 'fp-member-1', 'Merged child',
              3, $10, $7, '0.9.0', '1.0.0', false, NULL, NULL, 'unknown', 'ai', false)"#,
    )
    .bind(exc1_kept)
    .bind(exc1_twin)
    .bind(exc1_member)
    .bind(project_id)
    .bind(host_kept)
    .bind(host_dup)
    .bind(t2)
    .bind(t3)
    .bind(user_id)
    .bind(t1)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        r#"UPDATE "TelemetryException" SET "mergedIntoTelemetryExceptionId" = $1 WHERE "_id" = $2"#,
    )
    .bind(exc1_twin)
    .bind(exc1_member)
    .execute(&mut *conn)
    .await?;
    let act_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryExceptionActivity" ("_id", version, "projectId", "telemetryExceptionId", "activityType")
           VALUES ($1, 1, $2, $3, 'Created')"#,
    )
    .bind(act_id)
    .bind(project_id)
    .bind(exc1_twin)
    .execute(&mut *conn)
    .await?;

    // Twin Pair 2: kept merged into resolved survivor; twin merged into twin_survivor with newer
    // lastSeenAt -> exercises survivor take_in, survivor reopening, and twin_survivor count rollback!
    let exc2_survivor = Uuid::new_v4();
    let exc2_twin_survivor = Uuid::new_v4();
    let exc2_kept = Uuid::new_v4();
    let exc2_twin = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException"
           ("_id", version, "projectId", "primaryEntityId", fingerprint, "occuranceCount",
            "firstSeenAt", "lastSeenAt", "isResolved", "markedAsResolvedAt")
           VALUES
             ($1, 1, $5, $6, 'fp-surv-2', 20, $8, $9, true, $9),
             ($2, 1, $5, $7, 'fp-tsurv-2', 15, $8, $9, false, NULL),
             ($3, 1, $5, $6, 'fp-twin-2', 4, $8, $9, false, NULL),
             ($4, 1, $5, $7, 'fp-twin-2', 6, $8, $10, false, NULL)"#,
    )
    .bind(exc2_survivor)
    .bind(exc2_twin_survivor)
    .bind(exc2_kept)
    .bind(exc2_twin)
    .bind(project_id)
    .bind(host_kept)
    .bind(host_dup)
    .bind(t1)
    .bind(t2)
    .bind(t3)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        r#"UPDATE "TelemetryException" SET "mergedIntoTelemetryExceptionId" = $1 WHERE "_id" = $2"#,
    )
    .bind(exc2_survivor)
    .bind(exc2_kept)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        r#"UPDATE "TelemetryException" SET "mergedIntoTelemetryExceptionId" = $1 WHERE "_id" = $2"#,
    )
    .bind(exc2_twin_survivor)
    .bind(exc2_twin)
    .execute(&mut *conn)
    .await?;

    // Twin Pair 3: kept was merged INTO twin (`kept_was_merged_into_twin = true`) -> unlinks kept!
    let exc3_kept = Uuid::new_v4();
    let exc3_twin = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException"
           ("_id", version, "projectId", "primaryEntityId", fingerprint, "occuranceCount", "firstSeenAt", "lastSeenAt")
           VALUES
             ($1, 1, $3, $4, 'fp-twin-3', 3, $6, $6),
             ($2, 1, $3, $5, 'fp-twin-3', 8, $6, $7)"#,
    )
    .bind(exc3_kept)
    .bind(exc3_twin)
    .bind(project_id)
    .bind(host_kept)
    .bind(host_dup)
    .bind(t1)
    .bind(t2)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        r#"UPDATE "TelemetryException"
           SET "mergedIntoTelemetryExceptionId" = $1, "mergedAt" = now(), "mergedByUserId" = $2
           WHERE "_id" = $3"#,
    )
    .bind(exc3_twin)
    .bind(user_id)
    .bind(exc3_kept)
    .execute(&mut *conn)
    .await?;

    Ok(SeededExceptionTwins {
        exc1_kept,
        exc1_member,
        act_id,
        exc2_survivor,
        exc2_twin_survivor,
        exc3_kept,
    })
}

#[tokio::test]
async fn bridge_merge_duplicate_hosts_and_exception_twins_live_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, "Duplicate Hosts Proj").await?;
    let user_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", version, email, slug) VALUES ($1, 1, 'host@test.local', 'host-u')"#)
        .bind(user_id)
        .execute(&pool)
        .await?;

    let mut conn = pool.acquire().await?.detach();
    for idx in [
        "IDX_docker_host_project_lower_host_identifier",
        "IDX_podman_host_project_lower_host_identifier",
        "IDX_host_project_lower_host_identifier",
    ] {
        (&mut conn)
            .execute(sqlx::AssertSqlSafe(format!(
                r#"DROP INDEX IF EXISTS "{idx}""#
            )))
            .await?;
    }

    let now = Utc::now();
    let t1 = now - ChronoDuration::hours(5);
    let t2 = now - ChronoDuration::hours(3);
    let t3 = now - ChronoDuration::hours(1);

    // 1. Duplicate DockerHost and PodmanHost (case-insensitive hostIdentifier)
    let dh_kept = Uuid::new_v4();
    let dh_dup = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DockerHost"
           ("_id", version, "projectId", name, slug, "hostIdentifier", "osType", "lastSeenAt", "createdAt")
           VALUES
             ($1, 1, $3, 'dh-1', 'dh-1', 'Docker-Node', 'linux', $4, $4),
             ($2, 1, $3, 'dh-2', 'dh-2', 'docker-node', 'ubuntu', $5, $5)"#,
    )
    .bind(dh_kept)
    .bind(dh_dup)
    .bind(project_id)
    .bind(t1)
    .bind(t3)
    .execute(&mut conn)
    .await?;

    let ph_kept = Uuid::new_v4();
    let ph_dup = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "PodmanHost"
           ("_id", version, "projectId", name, slug, "hostIdentifier", "agentVersion", "lastSeenAt", "createdAt")
           VALUES
             ($1, 1, $3, 'ph-1', 'ph-1', 'Podman-Node', '1.0', $4, $4),
             ($2, 1, $3, 'ph-2', 'ph-2', 'podman-node', '2.0', $5, $5)"#,
    )
    .bind(ph_kept)
    .bind(ph_dup)
    .bind(project_id)
    .bind(t1)
    .bind(t3)
    .execute(&mut conn)
    .await?;

    // 2. Duplicate Host with kept archived & dup active (exercises taken_together, latest_of,
    // kept_or_first_of), plus FK referrers (HostFeed, HostLabel with collision) AND
    // non-FK TelemetryException twin merging with chained merges + child TelemetryExceptionActivity!
    let host_kept = Uuid::new_v4();
    let host_dup = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host"
           ("_id", version, "projectId", name, slug, "hostIdentifier", description,
            "isArchived", "archivedAt", "archivedByUserId", "osType", "lastSeenAt", "createdAt")
           VALUES
             ($1, 1, $3, 'web-1', 'web-1', 'Web-01', NULL, true, $4, $5, 'linux', $4, $4),
             ($2, 1, $3, 'web-1-dup', 'web-1-dup', 'web-01', 'Production web', false, NULL, NULL, 'debian', $6, $6)"#,
    )
    .bind(host_kept)
    .bind(host_dup)
    .bind(project_id)
    .bind(t1)
    .bind(user_id)
    .bind(t3)
    .execute(&mut conn)
    .await?;

    let lbl_shared = Uuid::new_v4();
    let lbl_dup_only = Uuid::new_v4();
    for (lid, name) in [(lbl_shared, "shared"), (lbl_dup_only, "dup-only")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", version, "projectId", name, slug, color)
               VALUES ($1, 1, $2, $3, $3, '#abcdef')"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .execute(&mut conn)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "HostLabel" ("hostId", "labelId")
           VALUES ($1, $3), ($2, $3), ($2, $4)"#,
    )
    .bind(host_kept)
    .bind(host_dup)
    .bind(lbl_shared)
    .bind(lbl_dup_only)
    .execute(&mut conn)
    .await?;

    sqlx::query(
        r#"INSERT INTO "HostFeed"
           ("_id", version, "projectId", "hostId", "feedInfoInMarkdown", "hostFeedEventType", "displayColor")
           VALUES ($1, 1, $2, $3, 'Started', 'HostCreated', '#00ff00')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(host_dup)
    .execute(&mut conn)
    .await?;

    let SeededExceptionTwins {
        exc1_kept,
        exc1_member,
        act_id,
        exc2_survivor,
        exc2_twin_survivor,
        exc3_kept,
    } = seed_duplicate_host_exception_twins(
        &mut conn,
        project_id,
        user_id,
        host_kept,
        host_dup,
        (t1, t2, t3),
    )
    .await?;

    let mig = bridge(
        1_806_700_000_000,
        "MergeDuplicateHostsAndAddUniqueHostIdentifier1806700000000",
        true,
        vec![BridgeStep::MergeDuplicateHostsAndAddUniqueHostIdentifier],
    );
    apply_bridge_migration_for_test(&mut conn, &mig, None).await?;

    // Verify Host merged: 1 row, unarchived (from active dup), newest osType, description taken!
    let host_row = sqlx::query(
        r#"SELECT "_id", description, "isArchived", "osType" FROM "Host" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(host_row.try_get::<Uuid, _>("_id")?, host_kept);
    assert_eq!(
        host_row
            .try_get::<Option<String>, _>("description")?
            .as_deref(),
        Some("Production web")
    );
    assert!(!host_row.try_get::<bool, _>("isArchived")?);
    assert_eq!(
        host_row.try_get::<Option<String>, _>("osType")?.as_deref(),
        Some("debian")
    );

    // Verify HostLabel merged without collision (2 distinct labels on host_kept) and HostFeed moved.
    let host_labels: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "HostLabel" WHERE "hostId" = $1"#)
            .bind(host_kept)
            .fetch_one(&mut conn)
            .await?;
    assert_eq!(host_labels, 2);
    let host_feeds: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "HostFeed" WHERE "hostId" = $1"#)
            .bind(host_kept)
            .fetch_one(&mut conn)
            .await?;
    assert_eq!(host_feeds, 1);

    // Verify Twin Pair 1 merged: reopened, manual errorClass won, occurrences summed, member reparented, activity moved.
    let e1 = sqlx::query(
        r#"SELECT "occuranceCount", "isResolved", "regressedAt", "errorClass", "errorClassSource", unhandled, message
           FROM "TelemetryException" WHERE "_id" = $1"#,
    )
    .bind(exc1_kept)
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(e1.try_get::<i32, _>("occuranceCount")?, 15);
    assert!(!e1.try_get::<bool, _>("isResolved")?);
    assert!(e1
        .try_get::<Option<chrono::DateTime<Utc>>, _>("regressedAt")?
        .is_some());
    assert_eq!(
        e1.try_get::<Option<String>, _>("errorClass")?.as_deref(),
        Some("network")
    );
    assert_eq!(
        e1.try_get::<Option<String>, _>("errorClassSource")?
            .as_deref(),
        Some("manual")
    );
    assert!(e1.try_get::<bool, _>("unhandled")?);
    assert_eq!(
        e1.try_get::<Option<String>, _>("message")?.as_deref(),
        Some("NPE in worker")
    );
    let moved_act_exc: Uuid = sqlx::query_scalar(
        r#"SELECT "telemetryExceptionId" FROM "TelemetryExceptionActivity" WHERE "_id" = $1"#,
    )
    .bind(act_id)
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(moved_act_exc, exc1_kept);
    let reparented: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "mergedIntoTelemetryExceptionId" FROM "TelemetryException" WHERE "_id" = $1"#,
    )
    .bind(exc1_member)
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(reparented, Some(exc1_kept));

    // Verify Twin Pair 2: survivor reopened + count incremented, twin_survivor count decremented.
    let surv_row = sqlx::query(
        r#"SELECT "occuranceCount", "isResolved" FROM "TelemetryException" WHERE "_id" = $1"#,
    )
    .bind(exc2_survivor)
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(surv_row.try_get::<i32, _>("occuranceCount")?, 26);
    assert!(!surv_row.try_get::<bool, _>("isResolved")?);
    let tsurv_count: i32 =
        sqlx::query_scalar(r#"SELECT "occuranceCount" FROM "TelemetryException" WHERE "_id" = $1"#)
            .bind(exc2_twin_survivor)
            .fetch_one(&mut conn)
            .await?;
    assert_eq!(tsurv_count, 9);

    // Verify Twin Pair 3: kept unlinked from deleted twin.
    let e3_merged: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "mergedIntoTelemetryExceptionId" FROM "TelemetryException" WHERE "_id" = $1"#,
    )
    .bind(exc3_kept)
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(e3_merged, None);

    let _ = conn.close().await;
    Ok(())
}
