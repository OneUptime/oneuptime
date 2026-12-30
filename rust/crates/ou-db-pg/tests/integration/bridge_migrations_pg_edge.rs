//! Edge-case and concurrent `23505` retry-loop live PostgreSQL integration
//! tests for the `#16293` bridge migrations (`#16375`, `#16461`), plus
//! coverage of `instance_change_events` and `private_user_invitations`.

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_db_pg::bridge_18x::{apply_bridge_migration_for_test, BridgeMigration, BridgeStep};
use ou_db_pg::instance_change_events::{write_instance_change_event, InstanceChangeEventToWrite};
use ou_db_pg::private_user_invitations::{
    InvitationCount, InvitationDecision, PrivateUserInvitation, PrivateUserInvitations,
    PrivateUserInvitationsRelay, PrivateUserResource,
};
use ou_db_pg::{backfill_incident_custom_field_variable_keys_on_pool, DbError, PgError};
use ou_testkit::TestPgDatabase;
use serde_json::json;
use sqlx::{Connection, Executor, PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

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
    let slug = format!("bpe-{}", id.simple());
    sqlx::query(r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, $2, $3)"#)
        .bind(id)
        .bind(name)
        .bind(slug)
        .execute(pool)
        .await?;
    Ok(id)
}

#[tokio::test]
async fn bridge_23505_retry_loops_recover_from_concurrent_duplicates_live_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, "Retry 23505 Proj").await?;
    let mut conn = pool.acquire().await?.detach();

    // 1. Loop 1 (`duplicate_hosts.rs`: MergeDuplicateMetricTypes):
    // A one-shot AFTER DELETE trigger inserts a fresh duplicate on attempt 1 so
    // `CREATE UNIQUE INDEX CONCURRENTLY` hits real PostgreSQL SQLSTATE 23505.
    // Attempt 2 merges the newly arrived duplicate and builds a valid unique index.
    (&mut conn)
        .execute(
            r#"DROP INDEX IF EXISTS "IDX_ec9ab273ef86103f8d59c2aad7";
               CREATE TABLE "MetricTypeOtherUniqRef" (
                 "_id" uuid PRIMARY KEY,
                 "metricTypeId" uuid NOT NULL REFERENCES "MetricType"("_id") ON DELETE CASCADE,
                 "code" text NOT NULL UNIQUE
               );
               CREATE TABLE "_mt_retry_guard" (fired int NOT NULL);
               INSERT INTO "_mt_retry_guard" VALUES (0);
               CREATE OR REPLACE FUNCTION _mt_insert_race_dup() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN
                 IF (SELECT fired FROM "_mt_retry_guard") = 0 THEN
                   UPDATE "_mt_retry_guard" SET fired = 1;
                   INSERT INTO "MetricType" ("_id", version, "projectId", name, description, unit)
                   VALUES (gen_random_uuid(), 1, OLD."projectId", OLD.name, 'race-desc', 'ms');
                 END IF;
                 RETURN OLD;
               END;
               $$;
               CREATE TRIGGER trg_mt_race AFTER DELETE ON "MetricType"
                 FOR EACH ROW EXECUTE FUNCTION _mt_insert_race_dup();"#,
        )
        .await?;

    let mt_kept = Uuid::new_v4();
    let mt_dup = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "MetricType"
           ("_id", version, "projectId", name, description, unit, "createdAt", "updatedAt")
           VALUES
             ($1, 1, $3, 'cpu.load', 'Kept desc', 'pct', $4, $4),
             ($2, 1, $3, 'cpu.load', 'Dup desc', 'ms', $5, $5)"#,
    )
    .bind(mt_kept)
    .bind(mt_dup)
    .bind(project_id)
    .bind(now - ChronoDuration::hours(2))
    .bind(now - ChronoDuration::hours(1))
    .execute(&mut conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MetricTypeOtherUniqRef" ("_id", "metricTypeId", code)
           VALUES ($1, $2, 'c1'), ($3, $4, 'c2')"#,
    )
    .bind(Uuid::new_v4())
    .bind(mt_kept)
    .bind(Uuid::new_v4())
    .bind(mt_dup)
    .execute(&mut conn)
    .await?;

    apply_bridge_migration_for_test(
        &mut conn,
        &bridge(
            1_809_188_870_000,
            "MergeDuplicateMetricTypesAndAddUniqueName1809188870000",
            true,
            vec![BridgeStep::MergeDuplicateMetricTypes],
        ),
        None,
    )
    .await?;

    let mt_fired: i32 = sqlx::query_scalar(r#"SELECT fired FROM "_mt_retry_guard""#)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(mt_fired, 1);
    let mt_remaining: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "MetricType" WHERE "projectId" = $1 AND name = 'cpu.load'"#,
    )
    .bind(project_id)
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(mt_remaining, 1);
    (&mut conn)
        .execute(r#"DROP TRIGGER trg_mt_race ON "MetricType""#)
        .await?;

    // 2. Loop 2 (`bridge_custom.rs`: MakeEscalationRuleRespondersUnique):
    // One-shot AFTER UPDATE trigger inserts a fresh live duplicate when the first duplicate is soft-deleted.
    let user_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", version, email, slug) VALUES ($1, 1, 'r23505@test.local', 'r23505-u')"#,
    )
    .bind(user_id)
    .execute(&mut conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Pol', 'pol-r23505')"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .execute(&mut conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule"
           ("_id", version, "projectId", "onCallDutyPolicyId", name, "order")
           VALUES ($1, 1, $2, $3, 'R1', 1)"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(policy_id)
    .execute(&mut conn)
    .await?;

    (&mut conn)
        .execute(
            r#"DROP INDEX IF EXISTS "IDX_OnCallDutyPolicyEscalationRuleUser_rule_user";
               CREATE TABLE "_esc_retry_guard" (fired int NOT NULL);
               INSERT INTO "_esc_retry_guard" VALUES (0);
               CREATE OR REPLACE FUNCTION _esc_insert_race_dup() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN
                 IF OLD."deletedAt" IS NULL AND NEW."deletedAt" IS NOT NULL
                    AND (SELECT fired FROM "_esc_retry_guard") = 0 THEN
                   UPDATE "_esc_retry_guard" SET fired = 1;
                   INSERT INTO "OnCallDutyPolicyEscalationRuleUser"
                     ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
                   VALUES (gen_random_uuid(), 1, NEW."projectId", NEW."onCallDutyPolicyId", NEW."onCallDutyPolicyEscalationRuleId", NEW."userId");
                 END IF;
                 RETURN NEW;
               END;
               $$;
               CREATE TRIGGER trg_esc_race AFTER UPDATE ON "OnCallDutyPolicyEscalationRuleUser"
                 FOR EACH ROW EXECUTE FUNCTION _esc_insert_race_dup();"#,
        )
        .await?;

    for _ in 0..2 {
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
    let esc_fired: i32 = sqlx::query_scalar(r#"SELECT fired FROM "_esc_retry_guard""#)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(esc_fired, 1);
    let esc_live: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "OnCallDutyPolicyEscalationRuleUser" WHERE "deletedAt" IS NULL"#,
    )
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(esc_live, 1);
    (&mut conn)
        .execute(r#"DROP TRIGGER trg_esc_race ON "OnCallDutyPolicyEscalationRuleUser""#)
        .await?;

    // 3. Loop 3 (`duplicate_hosts.rs`: MergeDuplicateHostsAndAddUniqueHostIdentifier):
    // One-shot AFTER DELETE trigger inserts a fresh duplicate Host on attempt 1, recovering on attempt 2.
    (&mut conn)
        .execute(
            r#"DROP INDEX IF EXISTS "IDX_host_project_lower_host_identifier";
               CREATE TABLE "_host_retry_guard" (fired int NOT NULL, max_fires int NOT NULL);
               INSERT INTO "_host_retry_guard" VALUES (0, 1);
               CREATE OR REPLACE FUNCTION _host_insert_race_dup() RETURNS trigger LANGUAGE plpgsql AS $$
               DECLARE
                 cur_fired int;
                 cur_max int;
               BEGIN
                 SELECT fired, max_fires INTO cur_fired, cur_max FROM "_host_retry_guard";
                 IF cur_fired < cur_max THEN
                   UPDATE "_host_retry_guard" SET fired = cur_fired + 1;
                   INSERT INTO "Host" ("_id", version, "projectId", name, slug, "hostIdentifier", "lastSeenAt")
                   VALUES (gen_random_uuid(), 1, OLD."projectId", 'race-host', 'race-host-' || cur_fired, OLD."hostIdentifier", now());
                 END IF;
                 RETURN OLD;
               END;
               $$;
               CREATE TRIGGER trg_host_race AFTER DELETE ON "Host"
                 FOR EACH ROW EXECUTE FUNCTION _host_insert_race_dup();"#,
        )
        .await?;

    for (name, slug, ident) in [("h1", "h1-r", "RaceHost"), ("h2", "h2-r", "racehost")] {
        sqlx::query(
            r#"INSERT INTO "Host" ("_id", version, "projectId", name, slug, "hostIdentifier", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .bind(ident)
        .execute(&mut conn)
        .await?;
    }

    let host_mig = bridge(
        1_806_700_000_000,
        "MergeDuplicateHostsAndAddUniqueHostIdentifier1806700000000",
        true,
        vec![BridgeStep::MergeDuplicateHostsAndAddUniqueHostIdentifier],
    );
    apply_bridge_migration_for_test(&mut conn, &host_mig, None).await?;
    let host_fired: i32 = sqlx::query_scalar(r#"SELECT fired FROM "_host_retry_guard""#)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(host_fired, 1);
    let host_remaining: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "Host" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&mut conn)
            .await?;
    assert_eq!(host_remaining, 1);

    // Exhausting all 5 retry attempts returns Err(MigrationStatement).
    (&mut conn)
        .execute(
            r#"DROP INDEX IF EXISTS "IDX_host_project_lower_host_identifier";
               UPDATE "_host_retry_guard" SET fired = 0, max_fires = 10;"#,
        )
        .await?;
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", version, "projectId", name, slug, "hostIdentifier", "lastSeenAt")
           VALUES ($1, 1, $2, 'h3', 'h3-r', 'RACEHOST', now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&mut conn)
    .await?;
    let err = apply_bridge_migration_for_test(&mut conn, &host_mig, None)
        .await
        .err()
        .ok_or("expected retry exhaustion error")?;
    assert!(matches!(err, PgError::MigrationStatement { .. }));

    let _ = conn.close().await;
    Ok(())
}

#[tokio::test]
async fn bridge_duplicate_hosts_indexes_and_legacy_exception_schema_live_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, "Host Edge Proj").await?;
    let mut conn = pool.acquire().await?.detach();

    (&mut conn)
        .execute(
            r#"DROP INDEX IF EXISTS "IDX_host_project_lower_host_identifier";
               CREATE TABLE "HostPartialRef" (
                 "_id" uuid PRIMARY KEY,
                 "hostId" uuid NOT NULL REFERENCES "Host"("_id") ON DELETE CASCADE,
                 tag text NOT NULL,
                 "deletedAt" timestamptz
               );
               CREATE UNIQUE INDEX "idx_host_partial_live"
                 ON "HostPartialRef" ("hostId", tag) WHERE "deletedAt" IS NULL;
               CREATE TABLE "HostNullsRef" (
                 "_id" uuid PRIMARY KEY,
                 "hostId" uuid NOT NULL REFERENCES "Host"("_id") ON DELETE CASCADE,
                 tag text
               );
               CREATE UNIQUE INDEX "idx_host_nulls_eq"
                 ON "HostNullsRef" ("hostId", tag) NULLS NOT DISTINCT;
               CREATE TABLE "HostBadExprRef" (
                 "_id" uuid PRIMARY KEY,
                 "hostId" uuid NOT NULL REFERENCES "Host"("_id") ON DELETE CASCADE,
                 tag text NOT NULL
               );
               CREATE UNIQUE INDEX "idx_host_bad_expr"
                 ON "HostBadExprRef" ("hostId", LOWER(tag));"#,
        )
        .await?;

    let now = Utc::now();
    let t1 = now - ChronoDuration::hours(4);
    let t2 = now - ChronoDuration::hours(2);
    let t3 = now - ChronoDuration::hours(1);

    let host_kept = Uuid::new_v4();
    let host_dup = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", version, "projectId", name, slug, "hostIdentifier", "lastSeenAt", "createdAt")
           VALUES
             ($1, 1, $3, 'edge-1', 'edge-1', 'Edge-Box', $4, $4),
             ($2, 1, $3, 'edge-2', 'edge-2', 'edge-box', $5, $5)"#,
    )
    .bind(host_kept)
    .bind(host_dup)
    .bind(project_id)
    .bind(t1)
    .bind(t3)
    .execute(&mut conn)
    .await?;

    // Unsupported expression unique index fails cleanly with descriptive MigrationStatement error.
    let mig = bridge(
        1_806_700_000_000,
        "MergeDuplicateHostsAndAddUniqueHostIdentifier1806700000000",
        true,
        vec![BridgeStep::MergeDuplicateHostsAndAddUniqueHostIdentifier],
    );
    let expr_err = apply_bridge_migration_for_test(&mut conn, &mig, None)
        .await
        .err()
        .ok_or("expected unsupported expression index error")?;
    assert!(
        expr_err
            .to_string()
            .contains("DuplicateRowMerge cannot interpret unique index"),
        "unexpected error: {expr_err}"
    );

    // Drop bad expression table and seed partial + NULLS NOT DISTINCT collisions.
    (&mut conn)
        .execute(r#"DROP TABLE "HostBadExprRef""#)
        .await?;
    sqlx::query(
        r#"INSERT INTO "HostPartialRef" ("_id", "hostId", tag, "deletedAt")
           VALUES ($1, $4, 'prod', NULL), ($2, $5, 'prod', NULL), ($3, $5, 'prod', now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(host_kept)
    .bind(host_dup)
    .execute(&mut conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "HostNullsRef" ("_id", "hostId", tag)
           VALUES ($1, $3, NULL), ($2, $4, NULL)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(host_kept)
    .bind(host_dup)
    .execute(&mut conn)
    .await?;

    // Drop newer TelemetryException columns so `has_merges == false` and missing-column fallbacks run!
    (&mut conn)
        .execute(
            r#"ALTER TABLE "TelemetryException"
                 DROP COLUMN IF EXISTS "mergedIntoTelemetryExceptionId",
                 DROP COLUMN IF EXISTS "resolvedInReleaseAfter",
                 DROP COLUMN IF EXISTS "markedAsResolvedByUserId""#,
        )
        .await?;

    // Pair A: both resolved (twin resolved later -> twin wins!), twin errorClassSource = 'declared'.
    let ex_a_kept = Uuid::new_v4();
    let ex_a_twin = Uuid::new_v4();
    // Pair B: kept resolved at t2, twin has regressedAt = t3 > t2 (reopens via regressedAt) and NULL lastSeenAt?
    // Actually give twin lastSeenAt = t3 AND regressedAt = t3 so came_back_at uses regressed_at > resolved_at!
    let ex_b_kept = Uuid::new_v4();
    let ex_b_twin = Uuid::new_v4();
    // Pair C: kept resolved at t2, twin has lastSeenAt = NULL (reopens_resolution seen_at=None -> stays resolved),
    // and both unresolved pair D with regressedAt.
    let ex_c_kept = Uuid::new_v4();
    let ex_c_twin = Uuid::new_v4();
    let ex_d_kept = Uuid::new_v4();
    let ex_d_twin = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "TelemetryException"
           ("_id", version, "projectId", "primaryEntityId", fingerprint, "occuranceCount",
            "firstSeenAt", "lastSeenAt", "isResolved", "markedAsResolvedAt", "regressedAt",
            "errorClass", "errorClassSource", unhandled)
           VALUES
             ($1, 1, $9, $10, 'fp-a', 2, $12, $12, true, $12, NULL, 'timeout', 'manual', false),
             ($2, 1, $9, $11, 'fp-a', 3, $12, $13, true, $13, NULL, 'auth', 'declared', false),
             ($3, 1, $9, $10, 'fp-b', 1, $12, $12, true, $13, NULL, 'unknown', 'ai', false),
             ($4, 1, $9, $11, 'fp-b', 4, $12, $14, false, NULL, $14, 'unknown', 'other', false),
             ($5, 1, $9, $10, 'fp-c', 2, $12, $12, true, $13, NULL, 'unknown', 'ai', false),
             ($6, 1, $9, $11, 'fp-c', 1, NULL, NULL, false, NULL, NULL, 'unknown', 'ai', false),
             ($7, 1, $9, $10, 'fp-d', 1, NULL, NULL, false, NULL, $12, 'unknown', 'ai', false),
             ($8, 1, $9, $11, 'fp-d', 1, $13, $13, false, NULL, $13, 'unknown', 'ai', false)"#,
    )
    .bind(ex_a_kept)
    .bind(ex_a_twin)
    .bind(ex_b_kept)
    .bind(ex_b_twin)
    .bind(ex_c_kept)
    .bind(ex_c_twin)
    .bind(ex_d_kept)
    .bind(ex_d_twin)
    .bind(project_id)
    .bind(host_kept)
    .bind(host_dup)
    .bind(t1)
    .bind(t2)
    .bind(t3)
    .execute(&mut conn)
    .await?;

    apply_bridge_migration_for_test(&mut conn, &mig, None).await?;

    // Partial ref kept 1 live + 1 soft-deleted; NULLS NOT DISTINCT ref kept 1 row.
    let partial_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "HostPartialRef" WHERE "hostId" = $1"#)
            .bind(host_kept)
            .fetch_one(&mut conn)
            .await?;
    assert_eq!(partial_count, 2);
    let nulls_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "HostNullsRef" WHERE "hostId" = $1"#)
            .bind(host_kept)
            .fetch_one(&mut conn)
            .await?;
    assert_eq!(nulls_count, 1);

    // Pair A kept resolved with declared errorClass; Pair B reopened with regressedAt.
    let a_row = sqlx::query(
        r#"SELECT "isResolved", "errorClass", "errorClassSource" FROM "TelemetryException" WHERE "_id" = $1"#,
    )
    .bind(ex_a_kept)
    .fetch_one(&mut conn)
    .await?;
    assert!(a_row.try_get::<bool, _>("isResolved")?);
    assert_eq!(
        a_row.try_get::<Option<String>, _>("errorClass")?.as_deref(),
        Some("auth")
    );
    assert_eq!(
        a_row
            .try_get::<Option<String>, _>("errorClassSource")?
            .as_deref(),
        Some("declared")
    );

    let b_resolved: bool =
        sqlx::query_scalar(r#"SELECT "isResolved" FROM "TelemetryException" WHERE "_id" = $1"#)
            .bind(ex_b_kept)
            .fetch_one(&mut conn)
            .await?;
    assert!(!b_resolved);

    let _ = conn.close().await;
    Ok(())
}

#[tokio::test]
async fn bridge_forms_cases_fk_actions_and_absent_legacy_tables_live_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, "Edge Forms Cases Proj").await?;
    let mut conn = pool.acquire().await?.detach();

    // 1. Special-letter transliteration (œ, đ, ı, ħ, ŧ, ŋ, ĸ) via backfill_incident_custom_field_variable_keys_on_pool.
    let cf_special = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentCustomField" ("_id", version, "projectId", name, "variableKey")
           VALUES ($1, 1, $2, 'Œuvre Đuro ı ħ ŧ ŋ ĸ', NULL)"#,
    )
    .bind(cf_special)
    .bind(project_id)
    .execute(&mut conn)
    .await?;
    backfill_incident_custom_field_variable_keys_on_pool(&pool, "SpecialTranslit").await?;
    let var_key: Option<String> =
        sqlx::query_scalar(r#"SELECT "variableKey" FROM "IncidentCustomField" WHERE "_id" = $1"#)
            .bind(cf_special)
            .fetch_one(&mut conn)
            .await?;
    assert_eq!(var_key.as_deref(), Some("oeuvre_duro_i_h_t_ng_k"));

    // 2. ConvertLegacyIncidentForms with NULL & non-object customFieldSettings.
    (&mut conn)
        .execute(
            r#"CREATE TABLE "IncidentForm" (
                 "_id" uuid PRIMARY KEY, "createdAt" timestamptz DEFAULT now() NOT NULL,
                 "updatedAt" timestamptz DEFAULT now() NOT NULL, version int NOT NULL,
                 "projectId" uuid NOT NULL, name text NOT NULL, description text,
                 "isEnabled" boolean NOT NULL, "shareKey" uuid NOT NULL,
                 "incidentSeverityId" uuid, "allowReporterToChooseSeverity" boolean,
                 "incidentTemplateId" uuid, "descriptionSetting" text,
                 "customFieldSettings" jsonb, "isReporterDetailsRequired" boolean,
                 "successMessage" text, "ipWhitelist" text, "createdByUserId" uuid
               )"#,
        )
        .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentForm"
           ("_id", version, "projectId", name, "isEnabled", "shareKey", "customFieldSettings")
           VALUES
             ($1, 1, $3, 'Null Settings', true, $4, NULL),
             ($2, 1, $3, 'Num Settings', true, $5, '42'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .execute(&mut conn)
    .await?;
    apply_bridge_migration_for_test(
        &mut conn,
        &bridge(
            1_797_400_000_000,
            "MigrateIncidentFormsToForms1797400000000",
            false,
            vec![BridgeStep::ConvertLegacyIncidentForms],
        ),
        None,
    )
    .await?;

    // 3. ConvertSecurityCaseValueReferences edge shapes (non-array, non-object, missing config,
    // unchanged rows, non-string/non-array values, status in sort).
    for (name, steps) in [
        ("PB NonArray", json!({"action": "Set Case Priority"})),
        (
            "PB Malformed",
            json!([123, {"action": "Set Case Priority"}, {"action": "Set Case Priority", "config": {}}]),
        ),
        (
            "PB Unmapped",
            json!([
                {"action": "Set Case Priority", "config": {"priority": "Missing"}},
                {"action": "Set Case Status", "config": {"status": "Missing"}},
                {"action": "Check Threat Intel", "config": {"raisePriorityTo": "Missing"}}
            ]),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityPlaybook" ("_id", version, "projectId", name, steps)
               VALUES ($1, 1, $2, $3, $4::jsonb)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(name)
        .bind(steps)
        .execute(&mut conn)
        .await?;
    }
    for (name, rule) in [
        ("Rule Str", json!("not-an-object")),
        ("Rule NoFilters", json!({})),
        (
            "Rule Mixed",
            json!({"filters": [123, {"checkOn": "Security Case Priority", "value": 99}]}),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationRule"
               ("_id", version, "projectId", name, "notificationRule", "eventType", "workspaceType")
               VALUES ($1, 1, $2, $3, $4::jsonb, 'Security Case', 'Slack')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(name)
        .bind(rule)
        .execute(&mut conn)
        .await?;
    }
    for (name, query, sort) in [
        (
            "View Odd",
            json!({"priority": 99, "status": {"value": ["Unknown"]}}),
            json!({"status": "DESC"}),
        ),
        (
            "View Unchanged",
            json!({"title": "ok"}),
            json!({"createdAt": "ASC"}),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "TableView" ("_id", version, "projectId", name, "tableId", query, sort)
               VALUES ($1, 1, $2, $3, 'security-cases-table', $4::jsonb, $5::jsonb)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(name)
        .bind(query)
        .bind(sort)
        .execute(&mut conn)
        .await?;
    }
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

    // 4. ReplaceForeignKey with RESTRICT, SET DEFAULT, and omitted ON DELETE / ON UPDATE clauses.
    (&mut conn)
        .execute(
            r#"CREATE TABLE "fk_p" (id int PRIMARY KEY);
               CREATE TABLE "fk_c" (id int PRIMARY KEY, pid int DEFAULT 1);"#,
        )
        .await?;
    let fk_mig = bridge(
        9_001,
        "FkActionsEdge",
        true,
        vec![
            BridgeStep::AddForeignKey {
                table: r#""fk_c""#.to_string(),
                name: "FK_edge".to_string(),
                quoted_name: r#""FK_edge""#.to_string(),
                definition: r#"FOREIGN KEY (pid) REFERENCES "fk_p"(id)"#.to_string(),
            },
            BridgeStep::ReplaceForeignKey {
                table: r#""fk_c""#.to_string(),
                name: "FK_edge".to_string(),
                quoted_name: r#""FK_edge""#.to_string(),
                definition: r#"FOREIGN KEY (pid) REFERENCES "fk_p"(id) ON DELETE RESTRICT"#
                    .to_string(),
            },
            BridgeStep::ReplaceForeignKey {
                table: r#""fk_c""#.to_string(),
                name: "FK_edge".to_string(),
                quoted_name: r#""FK_edge""#.to_string(),
                definition: r#"FOREIGN KEY (pid) REFERENCES "fk_p"(id) ON DELETE SET DEFAULT"#
                    .to_string(),
            },
        ],
    );
    apply_bridge_migration_for_test(&mut conn, &fk_mig, None).await?;
    let del_code: String = sqlx::query_scalar(
        r#"SELECT confdeltype::text FROM pg_constraint WHERE conname = 'FK_edge'"#,
    )
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(del_code, "d");

    // 5. MigrateTelemetryServiceToService on empty DB where legacy TelemetryService tables do NOT exist.
    let (_empty_db, empty_pool) = match TestPgDatabase::create_empty().await? {
        Some(db) => {
            let p = db.connect().await?;
            (db, p)
        }
        None => return Ok(()),
    };
    let mut econn = empty_pool.acquire().await?.detach();
    (&mut econn)
        .execute(
            r#"CREATE TABLE public.migrations (id serial PRIMARY KEY, "timestamp" bigint NOT NULL, name varchar NOT NULL);
               CREATE TABLE "Service" ("_id" uuid PRIMARY KEY);
               CREATE TABLE "MetricType" ("_id" uuid PRIMARY KEY);
               CREATE TABLE "TelemetryException" ("_id" uuid PRIMARY KEY, "telemetryServiceId" uuid);
               CREATE TABLE "TelemetryUsageBilling" ("_id" uuid PRIMARY KEY, "telemetryServiceId" uuid);"#,
        )
        .await?;
    apply_bridge_migration_for_test(
        &mut econn,
        &bridge(
            1_767_979_448_478,
            "MigrationName1767979448478",
            false,
            vec![BridgeStep::MigrateTelemetryServiceToService],
        ),
        None,
    )
    .await?;

    let _ = econn.close().await;
    let _ = conn.close().await;
    Ok(())
}

struct DummyInvitations;

#[async_trait]
impl PrivateUserInvitations for DummyInvitations {
    async fn decide(
        &self,
        _kind: PrivateUserResource,
        _project_id: &str,
        _resource_id: &str,
        _email: &str,
    ) -> Result<InvitationDecision, DbError> {
        Ok(InvitationDecision::Send(InvitationCount(Box::new(1_u32))))
    }

    async fn give_back(
        &self,
        _kind: PrivateUserResource,
        _resource_id: &str,
        _count: InvitationCount,
    ) {
    }

    async fn send(&self, _invitation: PrivateUserInvitation) {}

    async fn tell_previous_address(
        &self,
        _change: ou_db_pg::private_user_invitations::PrivateUserAddressChange,
    ) {
    }
}

#[tokio::test]
async fn instance_change_events_and_private_user_invitations_relay_live_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let event = InstanceChangeEventToWrite {
        kind: "migrations-ran".to_string(),
        occurred_at: Utc::now(),
        app_version: Some("18.8.0".to_string()),
        actor_user_id: None,
        summary: "Applied bridge migrations".to_string(),
        metadata: Some(json!({"count": 2})),
        dedupe_key: Some("bridge-test-dedupe-key".to_string()),
    };
    assert!(write_instance_change_event(&pool, &event).await?);
    assert!(
        !write_instance_change_event(&pool, &event).await?,
        "duplicate dedupe_key must return Ok(false)"
    );
    let no_dedupe = InstanceChangeEventToWrite {
        dedupe_key: None,
        metadata: None,
        ..event
    };
    assert!(write_instance_change_event(&pool, &no_dedupe).await?);

    // Exercise PrivateUserInvitationsRelay and InvitationCount Debug impls.
    let relay = PrivateUserInvitationsRelay::new();
    assert!(relay.get().is_none());
    assert!(format!("{relay:?}").contains("is_filled: false"));
    let impl_arc: Arc<dyn PrivateUserInvitations> = Arc::new(DummyInvitations);
    assert!(relay.fill(Arc::clone(&impl_arc)));
    assert!(!relay.fill(Arc::clone(&impl_arc)));
    assert!(relay.get().is_some());
    assert!(format!("{relay:?}").contains("is_filled: true"));
    let count = InvitationCount(Box::new(42_u8));
    assert_eq!(format!("{count:?}"), "InvitationCount");

    // Verify InvitationDecision + PrivateUserInvitation construction.
    let inv = PrivateUserInvitation {
        kind: PrivateUserResource::StatusPage,
        resource_id: "sp-1".to_string(),
        email: "user@example.com".to_string(),
        token: "tok".to_string(),
    };
    let decision = impl_arc
        .decide(inv.kind, "p-1", &inv.resource_id, &inv.email)
        .await?;
    if let InvitationDecision::Send(c) = decision {
        impl_arc.give_back(inv.kind, &inv.resource_id, c).await;
    }
    impl_arc.send(inv).await;
    Ok(())
}
