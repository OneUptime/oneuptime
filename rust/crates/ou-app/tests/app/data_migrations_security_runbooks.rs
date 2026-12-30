//! Real PostgreSQL behavioral tests for all 4 security & runbook pre-`17.0.0`
//! migrations (`pre17_security_runbooks.rs`):
//! - `MoveGoogleSecOpsConnectionsToSecurityEventConnections`
//! - `MoveHuntressConnectionsToWorkflows`
//! - `MoveRunbookSecretsAndCredentialsToVariables`
//! - `RemoveRunbookCredentials`

use chrono::Utc;
use ou_app::data_migration_domain::AppDomainDataMigrationRunner;
use ou_app::datastores::Datastores;
use ou_crypto::{decrypt_strict, encrypt};
use ou_setup::migrations_17x::DomainDataMigrationRunner;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::support::{logged, Services, TestResult, LIMIT};

const CURR_SECRET: &str = "sec-runbook-migration-current-secret";
const PREV_SECRET: &str = "sec-runbook-migration-previous-secret";

async fn seed_project(pool: &sqlx::PgPool, name: &str, plan_id: Option<&str>) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let slug = format!("sr-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(id)
    .bind(name)
    .bind(slug)
    .bind(plan_id)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn move_google_secops_connections_and_runs_transforms_legacy_records() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let ds = Datastores::connect(&env, LIMIT).await?;
    let pool = &ds.postgres;
    let runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        None,
        None,
        &env,
        CURR_SECRET.to_string(),
        Some(PREV_SECRET.to_string()),
    );

    // When legacy tables do not exist, migration is a clean no-op.
    runner
        .run_domain_migration("MoveGoogleSecOpsConnectionsToSecurityEventConnections")
        .await?;

    let project_id = seed_project(pool, "SecOps Proj", None).await?;

    // Baseline schema includes GoogleSecOpsConnection & GoogleSecOpsConnectionRun;
    // seed realistic legacy rows directly into the real baseline tables!
    // Connection 1: encrypted with PREVIOUS secret, wrapped in HashedString envelope, forcedAdvance poll result
    let conn1_id = Uuid::new_v4();
    let sa1_enc = encrypt(
        r#"{"type":"service_account","client_email":"a@g.iam"}"#,
        PREV_SECRET,
    );
    let sa1_wrapped = json!({"_type": "HashedString", "value": sa1_enc}).to_string();
    let poll_result_1 = json!({
        "type": "poll",
        "forcedAdvance": true,
        "windowEnd": "2026-03-01T12:00:00Z",
        "basis": "detectionTime",
        "checks": [
            { "name": "Token Exchange", "status": "success", "durationMs": 42, "message": "ok" },
            { "name": "List Detections", "status": "failed", "durationMs": 100, "message": "403" },
            { "name": "", "status": "warn", "durationMs": 5, "message": "warn" },
            { "name": "Skip Step", "status": "unknown", "message": "skip" }
        ],
        "samples": [
            { "id": "s1", "ruleName": "Rule 1", "detectionTime": "2026-03-01T11:55:00Z", "isAlert": true },
            { "id": "s2", "title": "Custom Title", "severity": "High", "createdTime": "2026-03-01T11:50:00Z", "eventTime": "2026-03-01T11:49:00Z" }
        ]
    });
    sqlx::query(
        r#"INSERT INTO "GoogleSecOpsConnection"
           ("_id", "version", "projectId", "name", "region", "instanceResourceName", "serviceAccountJson",
            "isEnabled", "pollIntervalInMinutes", "includeNonAlertingDetections",
            "lastPollResult", "cursor")
           VALUES ($1, 1, $2, 'Prod SecOps', 'us', 'projects/p/locations/us/instances/i', $3,
                   true, 10, true, $4::jsonb, '2026-03-01T12:00:00Z')"#,
    )
    .bind(conn1_id)
    .bind(project_id)
    .bind(&sa1_wrapped)
    .bind(&poll_result_1)
    .execute(pool)
    .await?;

    // Connection 2: empty/corrupt secret -> skipped gracefully
    let conn2_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "GoogleSecOpsConnection"
           ("_id", "version", "projectId", "name", "region", "instanceResourceName", "serviceAccountJson", "isEnabled")
           VALUES ($1, 1, $2, 'Broken SecOps', 'us', 'projects/p/locations/us/instances/bad', '   ', true)"#,
    )
    .bind(conn2_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    // Connection 3: plaintext secret + already-new SecurityConnectorTestReport result
    let conn3_id = Uuid::new_v4();
    let already_new_result = json!({
        "provider": "google-secops",
        "summary": "All good",
        "checks": [{ "key": "auth", "name": "Auth", "status": "pass", "durationMs": 1, "message": "ok" }]
    });
    sqlx::query(
        r#"INSERT INTO "GoogleSecOpsConnection"
           ("_id", "version", "projectId", "name", "region", "instanceResourceName", "serviceAccountJson",
            "isEnabled", "includeNonAlertingDetections", "lastPollResult")
           VALUES ($1, 1, $2, 'Plain SecOps', 'eu', 'projects/p/locations/eu/instances/i2',
                   '{"type":"service_account"}', true, false, $3::jsonb)"#,
    )
    .bind(conn3_id)
    .bind(project_id)
    .bind(&already_new_result)
    .execute(pool)
    .await?;

    // Runs for conn1: one completed, one running (interrupted -> failed)
    let run_done = Uuid::new_v4();
    let run_running = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "GoogleSecOpsConnectionRun"
           ("_id", "version", "projectId", "googleSecOpsConnectionId", "type", "status", "startedAt", "completedAt", "result")
           VALUES
             ($1, 1, $2, $3, 'test', 'completed', now(), now(), $4::jsonb),
             ($5, 1, $2, $3, 'poll', 'running', now(), NULL, NULL)"#,
    )
    .bind(run_done)
    .bind(project_id)
    .bind(conn1_id)
    .bind(&poll_result_1)
    .bind(run_running)
    .execute(pool)
    .await?;

    runner
        .run_domain_migration("MoveGoogleSecOpsConnectionsToSecurityEventConnections")
        .await?;

    // Verify conn1 migrated cleanly and secrets re-encrypted under CURR_SECRET
    let migrated = sqlx::query(
        r#"SELECT "provider", "name", "config", "secrets", "alertingOnly", "pollIntervalInMinutes", "lastPollResult"
           FROM "SecurityEventConnection" WHERE "_id" = $1"#,
    )
    .bind(conn1_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(migrated.try_get::<String, _>("provider")?, "google-secops");
    assert!(!migrated.try_get::<bool, _>("alertingOnly")?);
    assert_eq!(migrated.try_get::<i32, _>("pollIntervalInMinutes")?, 10);
    let secrets_ct: String = migrated.try_get("secrets")?;
    let decrypted =
        decrypt_strict(&secrets_ct, CURR_SECRET).ok_or("not encrypted with this secret")?;
    assert!(decrypted.contains("a@g.iam"), "{decrypted}");
    let lpr: Value = migrated.try_get("lastPollResult")?;
    assert_eq!(lpr["overlapFloor"], json!("2026-03-01T12:00:00.000Z"));
    assert_eq!(lpr["providerDetails"]["basis"], json!("detectionTime"));
    assert_eq!(lpr["checks"][0]["status"], json!("pass"));
    assert_eq!(lpr["checks"][1]["status"], json!("fail"));
    assert_eq!(lpr["checks"][2]["key"], json!("check-3"));
    assert_eq!(lpr["checks"][3]["status"], json!("skip"));

    // Legacy row disabled
    let legacy_enabled: bool =
        sqlx::query_scalar(r#"SELECT "isEnabled" FROM "GoogleSecOpsConnection" WHERE "_id" = $1"#)
            .bind(conn1_id)
            .fetch_one(pool)
            .await?;
    assert!(!legacy_enabled);

    // Corrupt conn2 skipped
    let conn2_exists: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "SecurityEventConnection" WHERE "_id" = $1"#,
    )
    .bind(conn2_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(conn2_exists, 0);

    // Interrupted running run marked failed with explanation
    let run_row = sqlx::query(
        r#"SELECT "status", "completedAt", "error" FROM "SecurityEventConnectionRun" WHERE "_id" = $1"#,
    )
    .bind(run_running)
    .fetch_one(pool)
    .await?;
    assert_eq!(run_row.try_get::<String, _>("status")?, "failed");
    assert!(run_row
        .try_get::<Option<chrono::DateTime<Utc>>, _>("completedAt")?
        .is_some());
    assert!(run_row
        .try_get::<Option<String>, _>("error")?
        .as_deref()
        .is_some_and(|e| e.contains("Google SecOps moved")));

    // Second run is idempotent (`exists.is_some()` branch)
    runner
        .run_domain_migration("MoveGoogleSecOpsConnectionsToSecurityEventConnections")
        .await?;
    Ok(())
}

#[tokio::test]
async fn move_huntress_connections_to_workflows_backfills_workflows_incidents_and_cache(
) -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[
        ("BILLING_ENABLED", "true"),
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,1,0,0",
        ),
    ]);
    let ds = Datastores::connect(&env, LIMIT).await?;
    let pool = &ds.postgres;
    let runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        None,
        ds.cache.clone(),
        &env,
        CURR_SECRET.to_string(),
        Some(PREV_SECRET.to_string()),
    );

    // Clean no-op when legacy tables absent
    runner
        .run_domain_migration("MoveHuntressConnectionsToWorkflows")
        .await?;

    let project_id = seed_project(pool, "Huntress Free Proj", Some("price_free_m")).await?;
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug")
           VALUES ($1, 1, 'huntress-owner@example.com', 'h-owner')"#,
    )
    .bind(user_id)
    .execute(pool)
    .await?;
    let owner_team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Owners', 'h-owners')"#,
    )
    .bind(owner_team)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES ($1, 1, $2, $3, 'ProjectOwner', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(owner_team)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(owner_team)
    .bind(user_id)
    .execute(pool)
    .await?;

    // Existing workflow with colliding name "Huntress Prod" to test suffix allocation ("Huntress Prod (2)")
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled")
           VALUES ($1, 1, $2, 'Huntress Prod', 'huntress-prod', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;

    // Incident + Policy + Label for Huntress joins and backfill
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Open', 'h-open', '#ef4444', 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'h-crit', '#ef4444', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Huntress Alert', 'h-alert', $3, $4)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(pool)
    .await?;
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'SOC Policy', 'soc-pol')"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    let label_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'huntress', 'huntress', '#22c55e')"#,
    )
    .bind(label_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    // Create legacy Huntress tables
    sqlx::query(
        r#"CREATE TABLE "HuntressConnection" (
               "_id" uuid PRIMARY KEY,
               "deletedAt" timestamptz,
               "projectId" uuid NOT NULL,
               "name" text,
               "signingSecret" text,
               "pageOnCallFor" text,
               "criticalIncidentSeverityId" uuid,
               "highIncidentSeverityId" uuid,
               "lowIncidentSeverityId" uuid,
               "watchedOrganizations" text,
               "resolveIncidentWhenReportCloses" boolean,
               "lastEventReceivedAt" timestamptz,
               "lastError" text,
               "lastErrorAt" timestamptz,
               "createdByUserId" uuid
           )"#,
    )
    .execute(pool)
    .await?;
    sqlx::query(
        r#"CREATE TABLE "HuntressConnectionOnCallDutyPolicy" (
               "huntressConnectionId" uuid NOT NULL,
               "onCallDutyPolicyId" uuid NOT NULL
           )"#,
    )
    .execute(pool)
    .await?;
    sqlx::query(
        r#"CREATE TABLE "HuntressConnectionLabel" (
               "huntressConnectionId" uuid NOT NULL,
               "labelId" uuid NOT NULL
           )"#,
    )
    .execute(pool)
    .await?;
    sqlx::query(
        r#"CREATE TABLE "HuntressIncidentReport" (
               "_id" uuid PRIMARY KEY,
               "deletedAt" timestamptz,
               "huntressConnectionId" uuid NOT NULL,
               "huntressIncidentReportId" text,
               "incidentId" uuid,
               "appliedMessageIds" jsonb,
               "updatedAt" timestamptz
           )"#,
    )
    .execute(pool)
    .await?;

    let conn_id = Uuid::new_v4();
    // Valid base64 (24 bytes = 32 base64 chars) whsec_ signing secret encrypted with PREV_SECRET
    let whsec_plain = "whsec_AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB";
    let whsec_enc = encrypt(whsec_plain, PREV_SECRET);
    sqlx::query(
        r#"INSERT INTO "HuntressConnection"
           ("_id", "projectId", "name", "signingSecret", "pageOnCallFor",
            "criticalIncidentSeverityId", "highIncidentSeverityId", "lowIncidentSeverityId",
            "watchedOrganizations", "resolveIncidentWhenReportCloses",
            "lastEventReceivedAt", "lastError", "lastErrorAt", "createdByUserId")
           VALUES ($1, $2, 'Huntress Prod', $3, 'high', $4, $4, $4,
                   E'Org A\nOrg B', false, now(), 'previous timeout', now(), $5)"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .bind(&whsec_enc)
    .bind(inc_sev)
    .bind(user_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "HuntressConnectionOnCallDutyPolicy" ("huntressConnectionId", "onCallDutyPolicyId")
           VALUES ($1, $2)"#,
    )
    .bind(conn_id)
    .bind(policy_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "HuntressConnectionLabel" ("huntressConnectionId", "labelId")
           VALUES ($1, $2)"#,
    )
    .bind(conn_id)
    .bind(label_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "HuntressIncidentReport"
           ("_id", "huntressConnectionId", "huntressIncidentReportId", "incidentId", "appliedMessageIds", "updatedAt")
           VALUES ($1, $2, 'rep-9001', $3, '["msg-1", "msg-2"]'::jsonb, now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(conn_id)
    .bind(incident_id)
    .execute(pool)
    .await?;

    // Second connection with pageOnCallFor = 'low' (direct edge, no if-else node)
    let conn_low_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "HuntressConnection"
           ("_id", "projectId", "name", "pageOnCallFor")
           VALUES ($1, $2, 'Huntress Low', 'low')"#,
    )
    .bind(conn_low_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "HuntressConnectionOnCallDutyPolicy" ("huntressConnectionId", "onCallDutyPolicyId")
           VALUES ($1, $2)"#,
    )
    .bind(conn_low_id)
    .bind(policy_id)
    .execute(pool)
    .await?;

    runner
        .run_domain_migration("MoveHuntressConnectionsToWorkflows")
        .await?;

    let wf_row = sqlx::query(
        r#"SELECT "name", "isWebhookSigningSecretSet", "lastWebhookError", "graph"
           FROM "Workflow" WHERE "_id" = $1"#,
    )
    .bind(conn_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(wf_row.try_get::<String, _>("name")?, "Huntress Prod (2)");
    assert!(wf_row.try_get::<bool, _>("isWebhookSigningSecretSet")?);
    assert_eq!(
        wf_row
            .try_get::<Option<String>, _>("lastWebhookError")?
            .as_deref(),
        Some("previous timeout")
    );
    let graph: Value = wf_row.try_get("graph")?;
    assert_eq!(graph["nodes"].as_array().map(Vec::len), Some(4));

    let wf_low_graph: Value =
        sqlx::query_scalar(r#"SELECT "graph" FROM "Workflow" WHERE "_id" = $1"#)
            .bind(conn_low_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(wf_low_graph["nodes"].as_array().map(Vec::len), Some(3));

    // Verify Incident.customFields.huntressReportId backfilled
    let custom_fields: Option<Value> =
        sqlx::query_scalar(r#"SELECT "customFields" FROM "Incident" WHERE "_id" = $1"#)
            .bind(incident_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(
        custom_fields
            .as_ref()
            .and_then(|v| v.get("huntressReportId"))
            .and_then(Value::as_str),
        Some("rep-9001")
    );

    // Verify delivery dedup key written to cache
    let dedup_key = format!("huntress-workflow-delivery-{conn_id}:msg-1");
    assert!(ds.cache_backend().get(&dedup_key).await?.is_some());

    // Idempotent second run
    runner
        .run_domain_migration("MoveHuntressConnectionsToWorkflows")
        .await?;
    Ok(())
}

#[tokio::test]
async fn move_runbook_secrets_and_remove_runbook_credentials_rewrite_steps_and_clean_tables(
) -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let ds = Datastores::connect(&env, LIMIT).await?;
    let pool = &ds.postgres;
    let runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        None,
        None,
        &env,
        CURR_SECRET.to_string(),
        Some(PREV_SECRET.to_string()),
    );

    let project_id = seed_project(pool, "Runbook Migration Proj", None).await?;

    // Seed 2 runners: 1 normal runner (kept on variables, cleared from KubernetesCluster.aiAccessRunnerId)
    // and 1 Kubernetes agent runner (filtered out from RunbookVariableRunner, KEPT on KubernetesCluster!)
    let normal_runner_id = Uuid::new_v4();
    let k8s_runner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "hostInfo")
           VALUES
             ($1, 1, $2, 'linux-runner', 'linux-runner', 'rk-normal-1234', '{}'::jsonb),
             ($3, 1, $2, 'k8s-agent', 'k8s-agent', 'rk-k8s-1234',
              '{"kubernetes": {"inCluster": true, "clusterIdentifier": "prod-eks"}}'::jsonb)"#,
    )
    .bind(normal_runner_id)
    .bind(project_id)
    .bind(k8s_runner_id)
    .execute(pool)
    .await?;

    // Seed 2 KubernetesCluster rows bound to normal_runner_id and k8s_runner_id
    let cluster_normal = Uuid::new_v4();
    let cluster_k8s = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster"
           ("_id", "version", "projectId", "name", "slug", "clusterIdentifier", "aiAccessRunnerId")
           VALUES
             ($1, 1, $2, 'Cluster Normal', 'cl-norm', 'cl-norm-id', $3),
             ($4, 1, $2, 'Cluster K8s', 'cl-k8s', 'cl-k8s-id', $5)"#,
    )
    .bind(cluster_normal)
    .bind(project_id)
    .bind(normal_runner_id)
    .bind(cluster_k8s)
    .bind(k8s_runner_id)
    .execute(pool)
    .await?;

    // Pre-existing RunbookVariable to exercise VariableNameAllocator::existed_before & collision suffix
    sqlx::query(
        r#"INSERT INTO "RunbookVariable" ("_id", "version", "projectId", "runbookId", "name", "isSecret")
           VALUES ($1, 1, $2, NULL, 'EXISTING_VAR', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;

    // Baseline schema already includes RunbookSecret/RunbookSecretRunner &
    // RunbookCredential/RunbookCredentialRunner (with column "sshHostname").
    // Seed legacy secrets: 1 new secret (with both runners linked), 1 colliding with EXISTING_VAR, 1 with same cleaned name to hit `-2` allocator
    let sec_new = Uuid::new_v4();
    let sec_dup = Uuid::new_v4();
    let sec_existing = Uuid::new_v4();
    let sec_val_enc = encrypt("super-secret-api-token", PREV_SECRET);
    sqlx::query(
        r#"INSERT INTO "RunbookSecret"
           ("_id", "version", "projectId", "name", "description", "secretValue", "isAvailableToGlobalRunners", "createdAt")
           VALUES
             ($1, 1, $2, 'API_TOKEN', 'Main API token', $3, false, now() - interval '3 minutes'),
             ($4, 1, $2, 'API TOKEN', 'Collides after sanitization', $3, true, now() - interval '2 minutes'),
             ($5, 1, $2, 'EXISTING_VAR', 'Already migrated', $3, false, now() - interval '1 minute')"#,
    )
    .bind(sec_new)
    .bind(project_id)
    .bind(&sec_val_enc)
    .bind(sec_dup)
    .bind(sec_existing)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RunbookSecretRunner" ("runbookSecretId", "runnerId")
           VALUES ($1, $2), ($1, $3)"#,
    )
    .bind(sec_new)
    .bind(normal_runner_id)
    .bind(k8s_runner_id)
    .execute(pool)
    .await?;

    // Legacy credentials:
    // 1. SSH with private key + passphrase + port 2222
    // 2. SSH with password + port 22
    // 3. Kubernetes with service account token + CA cert
    let cred_ssh_key = Uuid::new_v4();
    let cred_ssh_pw = Uuid::new_v4();
    let cred_k8s = Uuid::new_v4();
    let ssh_key_enc = encrypt("-----BEGIN KEY-----\nabc\n-----END KEY-----", CURR_SECRET);
    let ssh_pass_enc = encrypt("key-passphrase", PREV_SECRET);
    let ssh_pw_enc = encrypt("ssh-pw-123", CURR_SECRET);
    let k8s_tok_enc = encrypt("eyJhbGciOiJSUzI1NiJ9.k8s", CURR_SECRET);
    sqlx::query(
        r#"INSERT INTO "RunbookCredential"
           ("_id", "version", "projectId", "name", "credentialType", "sshHostname", "sshPort", "sshUsername",
            "sshPrivateKey", "sshPassword", "sshPassphrase",
            "kubernetesApiServerUrl", "kubernetesServiceAccountToken", "kubernetesCaCertificate")
           VALUES
             ($1, 1, $2, 'Prod Bastion', 'SSH', '10.1.2.3', 2222, 'ubuntu', $3, NULL, $4, NULL, NULL, NULL),
             ($5, 1, $2, 'Legacy Box', 'SSH', '10.1.2.4', 22, 'admin', NULL, $6, NULL, NULL, NULL, NULL),
             ($7, 1, $2, 'Prod EKS', 'Kubernetes', NULL, NULL, NULL, NULL, NULL, NULL,
              'https://k8s.internal:6443', $8, '-----BEGIN CERT-----')"#,
    )
    .bind(cred_ssh_key)
    .bind(project_id)
    .bind(&ssh_key_enc)
    .bind(&ssh_pass_enc)
    .bind(cred_ssh_pw)
    .bind(&ssh_pw_enc)
    .bind(cred_k8s)
    .bind(&k8s_tok_enc)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RunbookCredentialRunner" ("runbookCredentialId", "runnerId")
           VALUES ($1, $2), ($3, $2)"#,
    )
    .bind(cred_ssh_key)
    .bind(normal_runner_id)
    .bind(cred_k8s)
    .execute(pool)
    .await?;

    // Seed Runbook containing Bash, JavaScript, legacy SSH (key & pw), legacy K8s (Restart, Scale, DaemonSet fail, already-has-script strip)
    let runbook_id = Uuid::new_v4();
    let steps = json!([
        {
            "id": "s1",
            "type": "Bash",
            "config": { "script": "curl -H 'Authorization: {{runbookSecrets.API_TOKEN}}' https://api.test" }
        },
        {
            "id": "s2",
            "type": "JavaScript",
            "config": { "script": "const t = '{{runbookSecrets.EXISTING_VAR}}';" }
        },
        {
            "id": "s3",
            "type": "SSH",
            "config": {
                "credentialId": cred_ssh_key.to_string(),
                "command": "systemctl restart app",
                "agentId": normal_runner_id.to_string(),
                "timeoutInMs": 30000,
                "claimTimeoutInMs": 5000
            }
        },
        {
            "id": "s4",
            "type": "SSH",
            "config": {
                "credentialId": cred_ssh_pw.to_string(),
                "command": "uptime"
            }
        },
        {
            "id": "s5",
            "type": "Kubernetes",
            "config": {
                "credentialId": cred_k8s.to_string(),
                "action": "RestartWorkload",
                "workloadKind": "Deployment",
                "namespace": "prod",
                "workloadName": "api",
                "agentId": normal_runner_id.to_string(),
                "timeoutInMs": 60000,
                "claimTimeoutInMs": 10000
            }
        },
        {
            "id": "s6",
            "type": "Kubernetes",
            "config": {
                "credentialId": cred_k8s.to_string(),
                "action": "ScaleWorkload",
                "workloadKind": "DaemonSet",
                "namespace": "prod",
                "workloadName": "agent",
                "replicas": 2
            }
        },
        {
            "id": "s7",
            "type": "Kubernetes",
            "config": {
                "script": "kubectl get pods",
                "credentialId": cred_k8s.to_string(),
                "workloadKind": "Deployment"
            }
        }
    ]);
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "steps")
           VALUES ($1, 1, $2, 'Legacy Ops Runbook', 'legacy-ops-rb', $3::jsonb)"#,
    )
    .bind(runbook_id)
    .bind(project_id)
    .bind(&steps)
    .execute(pool)
    .await?;

    // 1. Run MoveRunbookSecretsAndCredentialsToVariables
    runner
        .run_domain_migration("MoveRunbookSecretsAndCredentialsToVariables")
        .await?;

    let updated_steps: Value =
        sqlx::query_scalar(r#"SELECT "steps" FROM "Runbook" WHERE "_id" = $1"#)
            .bind(runbook_id)
            .fetch_one(pool)
            .await?;
    let arr = updated_steps.as_array().ok_or("steps array")?;
    assert!(arr[0]["config"]["script"]
        .as_str()
        .is_some_and(|s| s.contains("{{global.variables.API_TOKEN}}")));
    assert!(arr[1]["config"]["script"]
        .as_str()
        .is_some_and(|s| s.contains("{{global.variables.EXISTING_VAR}}")));
    assert_eq!(arr[2]["config"]["host"], json!("10.1.2.3"));
    assert_eq!(arr[2]["config"]["port"], json!(2222));
    assert_eq!(
        arr[2]["config"]["signIn"],
        json!("{{global.variables.Prod_Bastion-ssh-key}}")
    );
    assert_eq!(
        arr[2]["config"]["passphrase"],
        json!("{{global.variables.Prod_Bastion-ssh-key-passphrase}}")
    );
    assert_eq!(arr[2]["config"]["script"], json!("systemctl restart app"));
    // Port 22 omitted on s4
    assert!(arr[3]["config"].get("port").is_none());
    assert_eq!(
        arr[3]["config"]["signIn"],
        json!("{{global.variables.Legacy_Box-ssh-password}}")
    );
    // K8s restart script & kubeconfig variable on s5
    assert_eq!(
        arr[4]["config"]["kubeconfig"],
        json!("{{global.variables.Prod_EKS-kubeconfig}}")
    );
    assert!(arr[4]["config"]["script"]
        .as_str()
        .is_some_and(|s| s.contains("kubectl patch deployment 'api' --namespace 'prod'")));
    // DaemonSet scale failure script on s6
    assert!(arr[5]["config"]["script"]
        .as_str()
        .is_some_and(|s| s.contains("DaemonSet workloads cannot be scaled")));
    // Legacy keys stripped from already-scripted step s7
    assert!(arr[6]["config"].get("credentialId").is_none());
    assert!(arr[6]["config"].get("workloadKind").is_none());

    // Verify k8s agent runner was filtered out of RunbookVariableRunner for API_TOKEN
    let api_token_var_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "RunbookVariable" WHERE "projectId" = $1 AND "name" = 'API_TOKEN'"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    let var_runners: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "runnerId" FROM "RunbookVariableRunner" WHERE "runbookVariableId" = $1"#,
    )
    .bind(api_token_var_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(var_runners, vec![normal_runner_id]);

    // 2. Run RemoveRunbookCredentials -> clears non-k8s KubernetesCluster.aiAccessRunnerId and empties legacy credential tables
    runner
        .run_domain_migration("RemoveRunbookCredentials")
        .await?;

    let cl_norm_runner: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "aiAccessRunnerId" FROM "KubernetesCluster" WHERE "_id" = $1"#,
    )
    .bind(cluster_normal)
    .fetch_one(pool)
    .await?;
    let cl_k8s_runner: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "aiAccessRunnerId" FROM "KubernetesCluster" WHERE "_id" = $1"#,
    )
    .bind(cluster_k8s)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        cl_norm_runner, None,
        "non-k8s-agent runner binding should be cleared"
    );
    assert_eq!(
        cl_k8s_runner,
        Some(k8s_runner_id),
        "k8s-agent runner binding must be preserved"
    );

    let remaining_creds: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "RunbookCredential""#)
            .fetch_one(pool)
            .await?;
    let remaining_cred_runners: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "RunbookCredentialRunner""#)
            .fetch_one(pool)
            .await?;
    assert_eq!(remaining_creds, 0);
    assert_eq!(remaining_cred_runners, 0);
    Ok(())
}

#[tokio::test]
async fn huntress_and_runbook_migrations_propagate_db_read_errors_without_partial_writes(
) -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let ds = Datastores::connect(&env, LIMIT).await?;
    let pool = &ds.postgres;
    let runner = AppDomainDataMigrationRunner::new(
        pool.clone(),
        None,
        None,
        &env,
        CURR_SECRET.to_string(),
        Some(PREV_SECRET.to_string()),
    );
    let project_id = seed_project(pool, "Error Propagation Proj", None).await?;

    // 1. Huntress: if reading HuntressConnectionOnCallDutyPolicy fails, no partial Workflow
    // (with empty onCallPolicyIds) is created, preserving legacy tables until retry succeeds.
    let conn_id = Uuid::new_v4();
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS "HuntressConnection" (
               "_id" uuid PRIMARY KEY,
               "projectId" uuid NOT NULL,
               "name" text,
               "signingSecret" text,
               "pageOnCallFor" text,
               "criticalIncidentSeverityId" uuid,
               "highIncidentSeverityId" uuid,
               "lowIncidentSeverityId" uuid,
               "watchedOrganizations" text,
               "resolveIncidentWhenReportCloses" boolean,
               "lastEventReceivedAt" timestamptz,
               "lastError" text,
               "lastErrorAt" timestamptz,
               "createdByUserId" uuid,
               "deletedAt" timestamptz
           )"#,
    )
    .execute(pool)
    .await?;
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS "HuntressConnectionOnCallDutyPolicy" (
               "huntressConnectionId" uuid NOT NULL,
               "onCallDutyPolicyId" uuid NOT NULL
           )"#,
    )
    .execute(pool)
    .await?;
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS "HuntressConnectionLabel" (
               "huntressConnectionId" uuid NOT NULL,
               "labelId" uuid NOT NULL
           )"#,
    )
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "HuntressConnection" ("_id", "projectId", "name", "pageOnCallFor")
           VALUES ($1, $2, 'Broken Policy Read', 'critical')"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    // Simulate a DB query failure on HuntressConnectionOnCallDutyPolicy.
    sqlx::query(
        r#"ALTER TABLE "HuntressConnectionOnCallDutyPolicy"
           RENAME COLUMN "onCallDutyPolicyId" TO "onCallDutyPolicyId_broken""#,
    )
    .execute(pool)
    .await?;
    runner
        .run_domain_migration("MoveHuntressConnectionsToWorkflows")
        .await?;
    let partial_wf_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "Workflow" WHERE "_id" = $1"#)
            .bind(conn_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(
        partial_wf_count, 0,
        "failed HuntressConnectionOnCallDutyPolicy query must not create a partial Workflow"
    );
    // Restore column so subsequent runs succeed cleanly.
    sqlx::query(
        r#"ALTER TABLE "HuntressConnectionOnCallDutyPolicy"
           RENAME COLUMN "onCallDutyPolicyId_broken" TO "onCallDutyPolicyId""#,
    )
    .execute(pool)
    .await?;

    // 2. RunbookSecretRunner query error propagates Err and creates zero partial RunbookVariable rows.
    let sec_id = Uuid::new_v4();
    let sec_enc = encrypt("secret-value", CURR_SECRET);
    sqlx::query(
        r#"INSERT INTO "RunbookSecret"
           ("_id", "version", "projectId", "name", "secretValue", "isAvailableToGlobalRunners")
           VALUES ($1, 1, $2, 'SHOULD_NOT_PARTIAL_MIGRATE', $3, false)"#,
    )
    .bind(sec_id)
    .bind(project_id)
    .bind(&sec_enc)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"ALTER TABLE "RunbookSecretRunner" RENAME COLUMN "runnerId" TO "runnerId_broken""#,
    )
    .execute(pool)
    .await?;
    let secret_res = runner
        .run_domain_migration("MoveRunbookSecretsAndCredentialsToVariables")
        .await;
    assert!(
        secret_res.is_err(),
        "RunbookSecretRunner query failure must propagate Err, got {secret_res:?}"
    );
    let partial_vars: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "RunbookVariable"
           WHERE "projectId" = $1 AND "name" = 'SHOULD_NOT_PARTIAL_MIGRATE'"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(partial_vars, 0);
    sqlx::query(
        r#"ALTER TABLE "RunbookSecretRunner" RENAME COLUMN "runnerId_broken" TO "runnerId""#,
    )
    .execute(pool)
    .await?;

    // 3. RemoveRunbookCredentials must propagate Err from credential move failure and NOT delete
    // legacy RunbookCredential rows!
    let cred_id = Uuid::new_v4();
    let pw_enc = encrypt("keep-me-safe", CURR_SECRET);
    sqlx::query(
        r#"INSERT INTO "RunbookCredential"
           ("_id", "version", "projectId", "name", "credentialType", "sshHostname", "sshUsername", "sshPassword")
           VALUES ($1, 1, $2, 'Preserve Cred', 'SSH', '10.0.0.5', 'root', $3)"#,
    )
    .bind(cred_id)
    .bind(project_id)
    .bind(&pw_enc)
    .execute(pool)
    .await?;
    let rb_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "steps")
           VALUES ($1, 1, $2, 'Cred Error RB', 'cred-err-rb', $3::jsonb)"#,
    )
    .bind(rb_id)
    .bind(project_id)
    .bind(json!([
        { "id": "s1", "type": "SSH", "config": { "credentialId": cred_id.to_string(), "command": "id" } }
    ]))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"ALTER TABLE "RunbookCredentialRunner" RENAME COLUMN "runnerId" TO "runnerId_broken""#,
    )
    .execute(pool)
    .await?;
    let remove_res = runner
        .run_domain_migration("RemoveRunbookCredentials")
        .await;
    assert!(
        remove_res.is_err(),
        "RemoveRunbookCredentials must propagate move-step DB failure, got {remove_res:?}"
    );
    let preserved_creds: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "RunbookCredential" WHERE "_id" = $1"#)
            .bind(cred_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(
        preserved_creds, 1,
        "legacy RunbookCredential must be preserved when move step fails"
    );
    sqlx::query(
        r#"ALTER TABLE "RunbookCredentialRunner" RENAME COLUMN "runnerId_broken" TO "runnerId""#,
    )
    .execute(pool)
    .await?;
    Ok(())
}
