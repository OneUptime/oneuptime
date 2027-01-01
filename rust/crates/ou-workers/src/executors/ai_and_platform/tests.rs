use super::*;
use crate::catalog::find_job_spec;
use crate::execution::{DeadlineReason, JobDeadline};
use crate::test_helpers::seed_row;
use chrono::SecondsFormat;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::presented_keys::key_hash;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
use std::sync::Arc;
use std::time::Duration;

mod overdue_jobs;

type TestResult = Result<(), Box<dyn std::error::Error>>;

mod failed_runs;
mod scheduled_runs;
mod shared_keys;

fn test_deps(pool: &sqlx::PgPool) -> ExecutorDeps {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    ExecutorDeps::new(pool.clone(), Arc::new(service), cache.clone()).with_pubsub(cache)
}

async fn run_spec(deps: &ExecutorDeps, name: &str) -> Result<JobExecutionResult, HandlerError> {
    let spec = find_job_spec(name, false)
        .ok_or_else(|| HandlerError::Failed(format!("unknown job spec {name}")))?;
    let ctx = WorkerJobContext::new(name, spec.queue, json!({}), JobDeadline::none());
    AiAndPlatformExecutor::new(deps.clone())
        .execute(spec, &ctx)
        .await
}

async fn insert_project(
    pool: &sqlx::PgPool,
    name: &str,
    auto_inc: bool,
    auto_alert: bool,
) -> Result<Uuid, sqlx::Error> {
    let slug = format!("{}-{}", name.to_ascii_lowercase(), Uuid::new_v4().simple());
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (
               version, name, slug, "isBlocked", "enableAi",
               "enableAutomaticIncidentInvestigation", "enableAutomaticAlertInvestigation"
           )
           VALUES (1, $1, $2, FALSE, TRUE, $3, $4)
           RETURNING "_id""#,
    )
    .bind(name)
    .bind(slug)
    .bind(auto_inc)
    .bind(auto_alert)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn pg_tokens_tool_import_bridge_agents_and_stranded_command_plan_parity() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = test_deps(&pool);
    let now = Utc::now();
    let project_id = insert_project(&pool, "OpsParity", true, true).await?;

    // 1. RevokeMintedRepositoryTokens is refused here, and marks no token revoked: only
    //    GitLab revokes one (`ou_code_host::minted_tokens`, registered by the server).
    let expired_tok: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CodeRepositoryMintedToken" (
               version, "projectId", "workerId", provider, "hostProjectId", "hostTokenId", "expiresAt"
           )
           VALUES (1, $1, $2, 'GitLab', '123', 'tok-1', $3) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(Uuid::new_v4())
    .bind(now - ChronoDuration::minutes(5))
    .fetch_one(&pool)
    .await?;
    let active_tok: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CodeRepositoryMintedToken" (
               version, "projectId", "workerId", provider, "hostProjectId", "hostTokenId", "expiresAt"
           )
           VALUES (1, $1, $2, 'GitLab', '123', 'tok-2', $3) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(Uuid::new_v4())
    .bind(now + ChronoDuration::hours(2))
    .fetch_one(&pool)
    .await?;
    let refused = run_spec(&deps, "AIAgent:RevokeMintedRepositoryTokens").await;
    assert!(
        matches!(&refused, Err(HandlerError::Failed(message)) if message.contains("minted token executor")),
        "{refused:?}"
    );
    let expired_revoked: bool = sqlx::query_scalar(
        r#"SELECT "revokedAt" IS NOT NULL FROM "CodeRepositoryMintedToken" WHERE "_id" = $1"#,
    )
    .bind(expired_tok)
    .fetch_one(&pool)
    .await?;
    let active_revoked: bool = sqlx::query_scalar(
        r#"SELECT "revokedAt" IS NOT NULL FROM "CodeRepositoryMintedToken" WHERE "_id" = $1"#,
    )
    .bind(active_tok)
    .fetch_one(&pool)
    .await?;
    assert!(
        !expired_revoked,
        "no token is marked revoked without GitLab"
    );
    assert!(!active_revoked);

    // 2. ToolImport jobs are owned by `ou_domain_platform` (`RUN_BY_A_DOMAIN_CRATE`) and
    //    refused here if that crate's executor was not registered.
    for tool_import_job in [
        "ToolImport:SweepStaleToolImports",
        "ToolImport:RunToolImport",
    ] {
        let refused = run_spec(&deps, tool_import_job).await;
        assert!(
            matches!(&refused, Err(HandlerError::Failed(message)) if message.contains("ou_domain_platform::tool_import")),
            "{tool_import_job}: {refused:?}"
        );
    }

    // 3. Stale KubernetesAiAgent & ResourceAiAgent are swept offline by Runner:UpdateLiveStatus.
    let cluster_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster" (version, "projectId", name, slug, "clusterIdentifier")
           VALUES (1, $1, 'prod-k8s', 'prod-k8s', 'prod-k8s') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let k8s_agent_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt")
           VALUES (1, $1, $2, 'connected', $3) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(now - ChronoDuration::minutes(10))
    .fetch_one(&pool)
    .await?;
    let res_agent_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ResourceAiAgent" (version, "projectId", "resourceType", "resourceId", "connectionStatus", "lastAliveAt")
           VALUES (1, $1, 'Host', $2, 'connected', $3) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(Uuid::new_v4())
    .bind(now - ChronoDuration::minutes(10))
    .fetch_one(&pool)
    .await?;
    crate::test_helpers::has_been_up(&deps).await?;
    run_spec(&deps, "Runner:UpdateLiveStatus").await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            r#"SELECT "connectionStatus" FROM "KubernetesAiAgent" WHERE "_id" = $1"#
        )
        .bind(k8s_agent_id)
        .fetch_one(&pool)
        .await?,
        "disconnected"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            r#"SELECT "connectionStatus" FROM "ResourceAiAgent" WHERE "_id" = $1"#
        )
        .bind(res_agent_id)
        .fetch_one(&pool)
        .await?,
        "disconnected"
    );

    Ok(())
}

#[tokio::test]
async fn remove_expired_unowned_certificates_matches_case_insensitively_and_protects_host_and_internal_rows(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut env = ou_config::EnvSource::new();
    env.set("HOST", "OneUptime.Example.COM:8443");
    let deps = test_deps(&pool).with_env(env);
    let now = Utc::now();
    let expired_40d = now - ChronoDuration::days(40);
    let expired_10d = now - ChronoDuration::days(10);
    let project_id = insert_project(&pool, "CertCleanup", false, false).await?;

    let status_page_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "StatusPage" (version, "projectId", name, slug)
           VALUES (1, $1, 'Status', 'status-cert-test') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let domain_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Domain" (version, "projectId", domain, slug, "domainVerificationText")
           VALUES (1, $1, 'example.org', 'example-org', 'verify-token') RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageDomain"
           (version, "projectId", "statusPageId", "domainId", subdomain, "fullDomain", "cnameVerificationToken")
           VALUES (1, $1, $2, $3, 'status', 'STATUS.Example.Org', 'cname-tok')"#,
    )
    .bind(project_id)
    .bind(status_page_id)
    .bind(domain_id)
    .execute(&pool)
    .await?;

    let insert_cert = |domain: String, expires_at: DateTime<Utc>| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                r#"INSERT INTO "AcmeCertificate"
                   (version, domain, certificate, "certificateKey", "issuedAt", "expiresAt")
                   VALUES (1, $1, 'cert', 'key', $2 - INTERVAL '90 days', $2) RETURNING "_id""#,
            )
            .bind(domain)
            .bind(expires_at)
            .fetch_one(&pool)
            .await
        }
    };

    // Must be kept:
    let owned_mixed_case = insert_cert("status.example.org".to_string(), expired_40d).await?;
    let primary_host_cert = insert_cert("oneuptime.example.com".to_string(), expired_40d).await?;
    let internal_account_key =
        insert_cert("__oneuptime_acme_account_key__".to_string(), expired_40d).await?;
    let within_grace = insert_cert("recent.example.net".to_string(), expired_10d).await?;
    // Must be deleted:
    let abandoned = insert_cert("abandoned.example.net".to_string(), expired_40d).await?;

    let result = run_spec(&deps, "Certificates:RemoveExpiredUnownedCertificates").await?;
    assert_eq!(result.records_processed, 1);

    for (id, should_exist, label) in [
        (owned_mixed_case, true, "case-insensitively owned domain"),
        (primary_host_cert, true, "primary HOST domain"),
        (internal_account_key, true, "internal __oneuptime_* row"),
        (within_grace, true, "expired < 30 days"),
        (abandoned, false, "genuinely abandoned expired > 30 days"),
    ] {
        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(SELECT 1 FROM "AcmeCertificate" WHERE "_id" = $1)"#,
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(exists, should_exist, "{label}");
    }

    // Verify IPv6 bracketed HOST (HostAddressUtil.stripPort parity: "[2001:db8::1]:8443" -> "[2001:db8::1]").
    let mut ipv6_env = ou_config::EnvSource::new();
    ipv6_env.set("HOST", "[2001:db8::1]:8443");
    let ipv6_deps = test_deps(&pool).with_env(ipv6_env);
    let ipv6_cert = insert_cert("[2001:db8::1]".to_string(), expired_40d).await?;
    let ipv6_result = run_spec(&ipv6_deps, "Certificates:RemoveExpiredUnownedCertificates").await?;
    // Only the previously primary host (`oneuptime.example.com`) is now unowned; IPv6 host stays!
    assert_eq!(ipv6_result.records_processed, 1);
    let ipv6_exists: bool =
        sqlx::query_scalar(r#"SELECT EXISTS(SELECT 1 FROM "AcmeCertificate" WHERE "_id" = $1)"#)
            .bind(ipv6_cert)
            .fetch_one(&pool)
            .await?;
    assert!(ipv6_exists, "bracketed IPv6 HOST certificate must be kept");

    Ok(())
}

#[tokio::test]
async fn live_runbooks_workflows_presented_keys_and_domain_crate_refusals() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = test_deps(&pool);
    let now = Utc::now();
    let project_id = insert_project(&pool, "PlatformSuite", false, false).await?;
    let pid_str = project_id.to_string();

    // 1. All domain-crate-owned jobs return explicit refusal errors when not overridden
    for job_name in [
        "AIChat:TimeoutStuckRuns",
        "AIAgent:SyncPullRequestStates",
        "AIAgent:FindPullRequestsToReviewInProduction",
        "AIAgent:ReportGitHubRunOutcomes",
        "AIAgent:VerifyFixesInProduction",
        "AI:EvaluateAdaptiveAutonomy",
        "AIInsight:ScanForInsights",
        "AutoRemediation:SettleStrandedSuggestions",
        "VideoCall:KeepVideoCallSignInsAlive",
    ] {
        let res = run_spec(&deps, job_name).await;
        assert!(
            res.is_err(),
            "{job_name} should refuse without domain crate"
        );
    }

    // 2. PresentedKeys:ProtectAtRest encrypts plaintext Probe.key, hashes ProjectSCIM.bearerToken,
    //    writes TelemetryIngestionKey.secretKeyHash, and repairs a poisoned lookup hash!
    let probe_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "Probe",
            json!({
                "name": "PlainProbe",
                "key": "plain-probe-secret-key",
                "probeVersion": "1.0.0",
                "isGlobalProbe": false,
                "shouldAutoEnableProbeOnNewMonitors": false
            }),
        )
        .await?,
    )?;
    let scim_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "ProjectSCIM",
            json!({ "name": "Scim1", "bearerToken": "plain-scim-token" }),
        )
        .await?,
    )?;
    let tik_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "TelemetryIngestionKey",
            json!({
                "name": "Ingest1",
                "secretKey": "ABCD-1234",
                "keyType": "All",
                "isEnabled": true,
                "allowedOrigins": []
            }),
        )
        .await?,
    )?;
    let tik_poison_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "TelemetryIngestionKey",
            json!({
                "name": "IngestPoison",
                "secretKey": encrypt("EFGH-5678", &deps.env.encryption_secret_or_default()),
                "secretKeyHash": "bad-poisoned-hash",
                "keyType": "All",
                "isEnabled": true,
                "allowedOrigins": []
            }),
        )
        .await?,
    )?;
    let pk_res = run_spec(&deps, "PresentedKeys:ProtectAtRest").await?;
    assert!(pk_res.records_processed >= 4);
    let enc_probe_key: String = sqlx::query_scalar(r#"SELECT "key" FROM "Probe" WHERE "_id" = $1"#)
        .bind(probe_id)
        .fetch_one(&pool)
        .await?;
    assert!(enc_probe_key.starts_with(ENCRYPTED_VALUE_PREFIX));
    let hashed_scim: String =
        sqlx::query_scalar(r#"SELECT "bearerToken" FROM "ProjectSCIM" WHERE "_id" = $1"#)
            .bind(scim_id)
            .fetch_one(&pool)
            .await?;
    assert!(hashed_scim.starts_with(STORED_HASH_PREFIX));
    let repaired_hash: Option<String> = sqlx::query_scalar(
        r#"SELECT "secretKeyHash" FROM "TelemetryIngestionKey" WHERE "_id" = $1"#,
    )
    .bind(tik_poison_id)
    .fetch_one(&pool)
    .await?;
    assert_ne!(repaired_hash.as_deref(), Some("bad-poisoned-hash"));
    let _ = tik_id;
    // Second run hits DataMigrations marker early-return
    let pk_res2 = run_spec(&deps, "PresentedKeys:ProtectAtRest").await?;
    assert_eq!(pk_res2.records_processed, 0);

    // 3. Workflow:TimeoutJobs marks Running WorkflowLog older than 10m as Timeout
    let wf_id = seed_row(
        &pool,
        &pid_str,
        "Workflow",
        json!({
            "name": "SlowWf",
            "graphRevision": 1,
            "isArchived": false,
            "isWebhookSigningSecretSet": false,
            "runAs": "System"
        }),
    )
    .await?;
    let wfl_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "WorkflowLog",
            json!({
                "workflowId": wf_id,
                "workflowStatus": "Running",
                "logs": "started",
                "startedAt": now - ChronoDuration::minutes(20),
                "canRunAgain": false,
                "isTestRun": false
            }),
        )
        .await?,
    )?;
    let wf_res = run_spec(&deps, "Workflow:TimeoutJobs").await?;
    assert_eq!(wf_res.records_processed, 1);
    let wfl_st: String =
        sqlx::query_scalar(r#"SELECT "workflowStatus" FROM "WorkflowLog" WHERE "_id" = $1"#)
            .bind(wfl_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(wfl_st, "Timeout");

    // 4. Runbook:StartScheduledRuns: unplanned -> plans; due + missed Skip; due -> starts;
    //    due + active + RunAfter -> stamps scheduleQueuedRunAt; then drains waiting once active finishes!
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let steps_json = json!([
        { "id": "step-1", "title": "Check Disk", "type": "script", "order": 1 }
    ]);
    let rb_unplanned = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "Runbook",
            json!({
                "name": "UnplannedRB",
                "isEnabled": true,
                "isScheduleEnabled": true,
                "scheduleCron": "*/5 * * * *",
                "scheduleTimezone": "UTC",
                "steps": steps_json
            }),
        )
        .await?,
    )?;
    let rb_due = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "Runbook",
            json!({
                "name": "DueRB",
                "isEnabled": true,
                "isScheduleEnabled": true,
                "scheduleCron": "*/5 * * * *",
                "scheduleTimezone": "UTC",
                "scheduleNextRunAt": now - ChronoDuration::minutes(1),
                "scheduleOverlapPolicy": "RunAfter",
                "steps": steps_json
            }),
        )
        .await?,
    )?;
    let rb_missed_skip = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "Runbook",
            json!({
                "name": "MissedSkipRB",
                "isEnabled": true,
                "isScheduleEnabled": true,
                "scheduleCron": "*/5 * * * *",
                "scheduleNextRunAt": now - ChronoDuration::hours(2),
                "scheduleMissedRunPolicy": "Skip",
                "steps": steps_json
            }),
        )
        .await?,
    )?;
    let _ = (rb_unplanned, rb_missed_skip);
    let sched_res = run_spec(&deps, "Runbook:StartScheduledRuns").await?;
    assert!(sched_res.records_processed >= 2);

    // Make rb_due due again while its previous execution is still active -> stamps scheduleQueuedRunAt
    sqlx::query(r#"UPDATE "Runbook" SET "scheduleNextRunAt" = $2 WHERE "_id" = $1"#)
        .bind(rb_due)
        .bind(now - ChronoDuration::seconds(30))
        .execute(&pool)
        .await?;
    let _ = run_spec(&deps, "Runbook:StartScheduledRuns").await?;
    let queued_at: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "scheduleQueuedRunAt" FROM "Runbook" WHERE "_id" = $1"#)
            .bind(rb_due)
            .fetch_one(&pool)
            .await?;
    assert!(queued_at.is_some());

    // Complete the active execution -> next StartScheduledRuns drains the waiting RunAfter run!
    sqlx::query(r#"UPDATE "RunbookExecution" SET "status" = 'Succeeded' WHERE "runbookId" = $1"#)
        .bind(rb_due)
        .execute(&pool)
        .await?;
    let drain_res = run_spec(&deps, "Runbook:StartScheduledRuns").await?;
    assert_eq!(drain_res.records_processed, 1);

    // 5. Runbook:RequeueLostScheduledRuns: requeues once, and fails an over-limit lost run
    let lost_requeue = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "RunbookExecution",
            json!({
                "runbookId": rb_due,
                "runbookNameSnapshot": "DueRB",
                "status": "Scheduled",
                "requeueCount": 0,
                "updatedAt": now - ChronoDuration::minutes(20)
            }),
        )
        .await?,
    )?;
    let lost_fail = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "RunbookExecution",
            json!({
                "runbookId": rb_due,
                "runbookNameSnapshot": "DueRB",
                "status": "Scheduled",
                "requeueCount": 5,
                "updatedAt": now - ChronoDuration::hours(2)
            }),
        )
        .await?,
    )?;
    let req_res = run_spec(&deps, "Runbook:RequeueLostScheduledRuns").await?;
    assert_eq!(req_res.records_processed, 2);
    let fail_st: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "RunbookExecution" WHERE "_id" = $1"#)
            .bind(lost_fail)
            .fetch_one(&pool)
            .await?;
    assert_eq!(fail_st, "Failed");
    let _ = lost_requeue;

    // 6. Runbook:TimeoutStuckExecutions: fails stuck execution, cancels its RunnerJob, and times out expired RunnerJobs
    let stuck_exec = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "RunbookExecution",
            json!({
                "runbookId": rb_due,
                "runbookNameSnapshot": "DueRB",
                "status": "Running",
                "requeueCount": 0,
                "stuckAfter": now - ChronoDuration::minutes(5),
                "stepExecutions": [
                    { "step": { "title": "Restart Nginx" }, "status": "Running" },
                    { "step": { "title": "Done Step" }, "status": "Succeeded" }
                ]
            }),
        )
        .await?,
    )?;
    let linked_job = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "RunnerJob",
            json!({
                "runbookExecutionId": stuck_exec,
                "status": "Running",
                "origin": "Runbook",
                "runsOnGlobalRunner": true,
                "script": "echo hi",
                "stepId": "step-1",
                "stepType": "script",
                "timeoutInMs": 60000,
                "claimDeadlineAt": now + ChronoDuration::minutes(5)
            }),
        )
        .await?,
    )?;
    let expired_job = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "RunnerJob",
            json!({
                "status": "Pending",
                "origin": "Runbook",
                "runsOnGlobalRunner": true,
                "script": "echo late",
                "stepId": "step-2",
                "stepType": "script",
                "timeoutInMs": 60000,
                "claimDeadlineAt": now - ChronoDuration::minutes(5)
            }),
        )
        .await?,
    )?;
    let to_res = run_spec(&deps, "Runbook:TimeoutStuckExecutions").await?;
    assert_eq!(to_res.records_processed, 2);
    let linked_st: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "RunnerJob" WHERE "_id" = $1"#)
            .bind(linked_job)
            .fetch_one(&pool)
            .await?;
    let exp_job_st: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "RunnerJob" WHERE "_id" = $1"#)
            .bind(expired_job)
            .fetch_one(&pool)
            .await?;
    assert_eq!(linked_st, "Cancelled");
    assert_eq!(exp_job_st, "TimedOut");

    // Undecryptable ciphertext in TelemetryIngestionKey exercises repair_target_lookup_hashes error path!
    let bad_key_id = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "TelemetryIngestionKey",
            json!({
                "name": "BadEnc",
                "secretKey": format!("{ENCRYPTED_VALUE_PREFIX}corrupted-not-decryptable"),
                "secretKeyHash": "stale"
            }),
        )
        .await?,
    )?;
    let target_tik = PRESENTED_KEY_TARGETS
        .iter()
        .copied()
        .find(|t| t.table == "TelemetryIngestionKey");
    if let Some(t) = target_tik {
        let (_rep, had_err, cut) = repair_target_lookup_hashes(
            &pool,
            t,
            "test-secret",
            Some("old-secret"),
            &JobDeadline::none(),
        )
        .await;
        assert!(had_err);
        assert!(!cut);
    }
    let _ = bad_key_id;

    // Dropping ou_jobs before start_scheduled_runbook_execution triggers enqueue failure ->
    // transaction rolls back cleanly leaving no orphaned RunbookExecution row (#21717)!
    sqlx::query(r#"DROP TABLE IF EXISTS "ou_jobs""#)
        .execute(&pool)
        .await?;
    let runs_before: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunbookExecution" WHERE "runbookId" = $1"#)
            .bind(rb_due)
            .fetch_one(&pool)
            .await?;
    assert!(
        !start_scheduled_runbook_execution(
            &deps,
            pool.begin().await?,
            ScheduledRun {
                project_id,
                runbook_id: rb_due,
                runbook_name: "DueRB",
                steps: None,
                trigger_details: json!({ "isCatchUp": true }),
                now,
            },
        )
        .await?
    );
    let enq_ok = start_scheduled_runbook_execution(
        &deps,
        pool.begin().await?,
        ScheduledRun {
            project_id,
            runbook_id: rb_due,
            runbook_name: "DueRB",
            steps: Some(&steps_json),
            trigger_details: json!({ "isCatchUp": true }),
            now,
        },
    )
    .await?;
    assert!(!enq_ok);
    let runs_after: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunbookExecution" WHERE "runbookId" = $1"#)
            .bind(rb_due)
            .fetch_one(&pool)
            .await?;
    assert_eq!(runs_after, runs_before);

    // Passed deadline guard on helper functions + step failure & cron edge cases
    let expired_dl = JobDeadline::none();
    expired_dl.end(DeadlineReason::Timeout("expired".to_string()));
    assert_eq!(self_heartbeat(&deps, &expired_dl).await?, 0);
    assert_eq!(timeout_workflow_jobs(&deps, &expired_dl).await?, 0);
    assert_eq!(protect_presented_keys_at_rest(&deps, &expired_dl).await?, 0);
    assert_eq!(start_scheduled_runbooks(&deps, &expired_dl).await?, 0);
    assert_eq!(
        requeue_lost_scheduled_runbooks(&deps, &expired_dl).await?,
        0
    );
    assert_eq!(
        timeout_stuck_runbook_executions(&deps, &expired_dl).await?,
        0
    );
    assert_eq!(
        remove_expired_unowned_certificates(&deps, &expired_dl).await?,
        0
    );
    if let Some(t) = target_tik {
        assert!(
            protect_target_in_place(&pool, t, "sec", &expired_dl)
                .await
                .2
        );
        assert!(
            repair_target_lookup_hashes(&pool, t, "sec", None, &expired_dl)
                .await
                .2
        );
    }
    let (none_steps, def_reason) = fail_running_step_executions(None, now);
    assert!(none_steps.is_none() && def_reason.contains("stopped making progress"));
    let (_, untitled_reason) =
        fail_running_step_executions(Some(json!([{ "status": "Running" }, "non-object"])), now);
    assert!(untitled_reason.contains("stopped making progress"));
    let (_, named_reason) = fail_running_step_executions(
        Some(json!([{ "step": { "name": "Fallback Name" }, "status": "WaitingOnRunner" }])),
        now,
    );
    assert!(named_reason.contains("Fallback Name"));
    assert!(compute_next_runbook_run(None, None, now).is_none());
    assert!(compute_next_runbook_run(Some("   "), None, now).is_none());
    assert!(compute_next_runbook_run(Some("not-a-cron"), None, now).is_none());
    assert!(compute_next_runbook_run(Some("* * * * * *"), None, now).is_none());
    assert!(compute_next_runbook_run(Some("*/5 * * * *"), Some("Invalid/Zone"), now).is_some());
    assert!(compute_next_runbook_run(Some("*/5 * * * *"), Some("America/New_York"), now).is_some());
    let _ = Duration::from_secs(1);

    Ok(())
}

/// A key stored under a hash nothing looks it up by is found again after the update, also where
/// every hash had been checked before it was made: they are checked once more, and only once.
#[tokio::test]
async fn a_key_made_after_the_hashes_were_checked_is_found_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = insert_project(&pool, "Shop", false, false)
        .await?
        .to_string();
    let (secret, key) = ("the server's secret", Uuid::new_v4().to_string());
    let made_for_vercel = json!({
        "name": "Vercel",
        "secretKey": encrypt(&key, secret),
        "secretKeyHash": sha256_hex(&key),
        "keyType": "Server",
        "allowedOrigins": []
    });
    seed_row(&pool, &project, "TelemetryIngestionKey", made_for_vercel).await?;
    for marker in [PROTECTED_AT_REST_MARKER, "RepairPresentedKeyLookupHashes"] {
        record_data_migration_marker(&pool, marker).await?;
    }
    let env = ou_config::EnvSource::from_pairs([("ENCRYPTION_SECRET", secret)]);
    let deps = test_deps(&pool).with_env(env);
    for repaired in [1, 0] {
        let written = protect_presented_keys_at_rest(&deps, &JobDeadline::none()).await?;
        assert_eq!(written, repaired);
        let hash: String =
            sqlx::query_scalar(r#"SELECT "secretKeyHash" FROM "TelemetryIngestionKey""#)
                .fetch_one(&pool)
                .await?;
        assert_eq!(hash, legacy_hash_bare(&key, secret));
    }
    Ok(())
}

/// The project that the key is written down as.
async fn whose(
    pool: &sqlx::PgPool,
    table: &str,
    column: &str,
    key: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "project_id" FROM "ou_presented_keys" WHERE "key_hash" = $1"#)
        .bind(key_hash(table, column, key))
        .fetch_optional(pool)
        .await
}

/// Whose the keys are that records have at the update is written down, and a day later once more: a
/// server of the release before, which may run on for a while, gives keys without doing so.
#[tokio::test]
async fn whose_the_keys_are_is_written_down_at_an_update() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let ours = insert_project(&pool, "Ours", false, false).await?;
    let theirs = insert_project(&pool, "Theirs", false, false).await?;
    let (secret, previous) = ("the server's secret", "the one before");
    let env = ou_config::EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", secret),
        ("ENCRYPTION_SECRET_PREVIOUS", previous),
    ]);
    let deps = test_deps(&pool).with_env(env);

    // Two projects share a key, which an older release let them: it is the one's that was made last.
    // A key that nobody can read stands in no other's way.
    let (shared, as_written) = ("Our-Hook".to_string(), Uuid::new_v4().to_string());
    for (project, under) in [(theirs, secret), (ours, previous)] {
        let workflow = json!({
            "name": "Hooked",
            "webhookSecretKey": encrypt(&shared, under),
            "webhookSecretKeyHash": legacy_hash_bare(&shared, under),
        });
        seed_row(&pool, &project.to_string(), "Workflow", workflow).await?;
    }
    for key in ["U2FsdGVkX1broken", &as_written.to_uppercase()] {
        let row = json!({ "name": "Ingest", "secretKey": key });
        seed_row(&pool, &ours.to_string(), "TelemetryIngestionKey", row).await?;
    }
    let link = || Uuid::new_v4().to_string();
    let links = [link(), link(), link()];
    let form = |link: &str| {
        let row = json!({ "name": "Form", "shareKey": link });
        let (pool, project) = (pool.clone(), ours.to_string());
        async move { seed_row(&pool, &project, "Form", row).await }
    };
    form(&links[0]).await?;

    let expired = JobDeadline::none();
    expired.end(DeadlineReason::Timeout("expired".to_string()));
    let secrets = (secret, Some(previous));
    assert_eq!(write_down_keys(&pool, secrets, &expired).await?, None);
    assert_eq!(whose(&pool, "Form", "shareKey", &links[0]).await?, None);

    let in_time = JobDeadline::none();
    let run = || protect_presented_keys_at_rest(&deps, &in_time);
    run().await?;
    for (table, column, key) in [
        ("Workflow", "webhookSecretKey", &shared),
        ("TelemetryIngestionKey", "secretKey", &as_written),
        ("Form", "shareKey", &links[0]),
    ] {
        let written_down = whose(&pool, table, column, key).await?;
        assert_eq!(written_down, Some(ours), "{table}.{column}");
    }

    // It is done once, and once more when a day has passed.
    let whose_links = || async {
        let mut written_down = Vec::new();
        for link in &links {
            written_down.push(whose(&pool, "Form", "shareKey", link).await?);
        }
        Ok::<_, sqlx::Error>(written_down)
    };
    form(&links[1]).await?;
    run().await?;
    assert_eq!(whose_links().await?, [Some(ours), None, None]);
    sqlx::query(
        r#"UPDATE "DataMigrations" SET "executedAt" = now() - interval '25 hours' WHERE "name" = $1"#,
    )
    .bind(KEYS_WRITTEN_DOWN_MARKER)
    .execute(&pool)
    .await?;
    run().await?;
    assert_eq!(whose_links().await?, [Some(ours), Some(ours), None]);
    form(&links[2]).await?;
    run().await?;
    assert_eq!(whose_links().await?, [Some(ours), Some(ours), None]);
    Ok(())
}

#[tokio::test]
async fn presented_keys_rotation_db_errors_and_runbook_stuck_lease_recovery() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let project_id = insert_project(&pool, "KeyRotAndRunbooks", false, false).await?;
    let pid_str = project_id.to_string();

    // 1. Key rotation repair: TelemetryIngestionKey encrypted under PREVIOUS_ENCRYPTION_SECRET
    //    with stale hash, plus a second plaintext row and whitespace-only row.
    //    Also mark ProtectPresentedKeysAtRest already done so protect loop is skipped and ONLY
    //    repair_target_lookup_hashes runs, decrypting via `previous_secret` and writing new hash!
    let old_secret = "old-rotation-secret-1";
    let new_secret = "new-rotation-secret-2";
    let rotated_tik = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "TelemetryIngestionKey",
            json!({
                "name": "RotatedKey",
                "secretKey": encrypt("  ROT-KEY-99  ", old_secret),
                "secretKeyHash": "outdated-hash",
                "keyType": "All",
                "isEnabled": true,
                "allowedOrigins": []
            }),
        )
        .await?,
    )?;
    let plaintext_tik = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "TelemetryIngestionKey",
            json!({
                "name": "PlainRepairKey",
                "secretKey": "PLAIN-KEY-42",
                "keyType": "All",
                "isEnabled": true,
                "allowedOrigins": []
            }),
        )
        .await?,
    )?;
    let blank_tik = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "TelemetryIngestionKey",
            json!({
                "name": "WhitespaceKey",
                "secretKey": "   ",
                "keyType": "All",
                "isEnabled": true,
                "allowedOrigins": []
            }),
        )
        .await?,
    )?;
    let _ = (plaintext_tik, blank_tik);

    // Seed ProtectPresentedKeysAtRest marker only (not REPAIR_LOOKUP_HASHES_MARKER)
    record_data_migration_marker(&pool, PROTECTED_AT_REST_MARKER).await?;

    let mut rot_env = ou_config::EnvSource::new();
    rot_env.set("ENCRYPTION_SECRET", new_secret);
    rot_env.set("ENCRYPTION_SECRET_PREVIOUS", old_secret);
    let rot_deps = test_deps(&pool).with_env(rot_env);
    let repaired = protect_presented_keys_at_rest(&rot_deps, &JobDeadline::none()).await?;
    assert!(repaired >= 2);
    let updated_hash: Option<String> = sqlx::query_scalar(
        r#"SELECT "secretKeyHash" FROM "TelemetryIngestionKey" WHERE "_id" = $1"#,
    )
    .bind(rotated_tik)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        updated_hash.as_deref(),
        Some(legacy_hash_bare("rot-key-99", new_secret).as_str())
    );

    // repair_target_lookup_hashes on target without lookup_hash_column returns (0, false, false).
    let probe_target = PRESENTED_KEY_TARGETS
        .iter()
        .copied()
        .find(|t| t.table == "Probe")
        .ok_or("Probe target")?;
    assert_eq!(
        repair_target_lookup_hashes(&pool, probe_target, new_secret, None, &JobDeadline::none())
            .await,
        (0, false, false)
    );

    // SQL error branches in protect_target_in_place & repair_target_lookup_hashes on unreachable pool.
    let bad_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(100))
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/postgres")?;
    let tik_target = PRESENTED_KEY_TARGETS
        .iter()
        .copied()
        .find(|t| t.table == "TelemetryIngestionKey")
        .ok_or("TelemetryIngestionKey target")?;
    let (w_err, had_err_p, cut_p) =
        protect_target_in_place(&bad_pool, tik_target, new_secret, &JobDeadline::none()).await;
    assert_eq!((w_err, had_err_p, cut_p), (0, true, false));
    let (r_err, had_err_r, cut_r) = repair_target_lookup_hashes(
        &bad_pool,
        tik_target,
        new_secret,
        None,
        &JobDeadline::none(),
    )
    .await;
    assert_eq!((r_err, had_err_r, cut_r), (0, true, false));

    // 2. Blocked project skips start_scheduled_runbook_execution cleanly.
    let blocked_project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug, "isBlocked")
           VALUES (1, 'BlockedProj', $1, TRUE) RETURNING "_id""#,
    )
    .bind(format!("blocked-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let steps = json!([{ "id": "s1", "title": "Step One", "type": "script", "order": 1 }]);
    assert!(
        !start_scheduled_runbook_execution(
            &test_deps(&pool),
            pool.begin().await?,
            ScheduledRun {
                project_id: blocked_project,
                runbook_id: Uuid::new_v4(),
                runbook_name: "BlockedRB",
                steps: Some(&steps),
                trigger_details: json!({}),
                now,
            },
        )
        .await?
    );

    // 3. Catch-up missed run (default policy, >5m late) sets triggerDetails.isCatchUp = true,
    //    and RunAfter waiting run stays queued while an active execution exists.
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let rb_catchup = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "Runbook",
            json!({
                "name": "CatchUpRB",
                "isEnabled": true,
                "isScheduleEnabled": true,
                "scheduleCron": "*/5 * * * *",
                "scheduleNextRunAt": now - ChronoDuration::minutes(30),
                "scheduleMissedRunPolicy": "Run",
                "scheduleOverlapPolicy": "Skip",
                "steps": steps
            }),
        )
        .await?,
    )?;
    let deps = test_deps(&pool);
    let started = start_scheduled_runbooks(&deps, &JobDeadline::none()).await?;
    assert_eq!(started, 1);
    let catchup_details: Option<Value> = sqlx::query_scalar(
        r#"SELECT "triggerDetails" FROM "RunbookExecution" WHERE "runbookId" = $1 LIMIT 1"#,
    )
    .bind(rb_catchup)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        catchup_details
            .as_ref()
            .and_then(|v| v.get("isCatchUp"))
            .and_then(Value::as_bool),
        Some(true)
    );
    // Set scheduleQueuedRunAt while active execution still exists -> waiting drain skips it.
    sqlx::query(r#"UPDATE "Runbook" SET "scheduleQueuedRunAt" = $2 WHERE "_id" = $1"#)
        .bind(rb_catchup)
        .bind(now - ChronoDuration::minutes(2))
        .execute(&pool)
        .await?;
    assert_eq!(
        start_scheduled_runbooks(&deps, &JobDeadline::none()).await?,
        0
    );

    // 4. RequeueLostScheduledRuns fails a run older than 24h even with requeueCount = 0.
    let old_lost = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "RunbookExecution",
            json!({
                "runbookId": rb_catchup,
                "runbookNameSnapshot": "CatchUpRB",
                "status": "Scheduled",
                "requeueCount": 0,
                "updatedAt": now - ChronoDuration::hours(30)
            }),
        )
        .await?,
    )?;
    assert_eq!(
        requeue_lost_scheduled_runbooks(&deps, &JobDeadline::none()).await?,
        1
    );
    let old_lost_st: String =
        sqlx::query_scalar(r#"SELECT status FROM "RunbookExecution" WHERE "_id" = $1"#)
            .bind(old_lost)
            .fetch_one(&pool)
            .await?;
    assert_eq!(old_lost_st, "Failed");

    // 5. TimeoutStuckExecutions: WaitingOnRunner with stuckAfter IS NULL past grace cutoff,
    //    leaves WaitingForManualStep untouched, and times out Claimed (expired lease) &
    //    Running (NULL lease past grace) RunnerJobs!
    let stuck_no_deadline = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "RunbookExecution",
            json!({
                "runbookId": rb_catchup,
                "runbookNameSnapshot": "CatchUpRB",
                "status": "WaitingOnRunner",
                "updatedAt": now - ChronoDuration::minutes(30),
                "stepExecutions": [
                    { "step": { "name": "Remote Step" }, "status": "WaitingOnRunner" }
                ]
            }),
        )
        .await?,
    )?;
    let manual_wait = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "RunbookExecution",
            json!({
                "runbookId": rb_catchup,
                "runbookNameSnapshot": "CatchUpRB",
                "status": "WaitingForManualStep",
                "updatedAt": now - ChronoDuration::hours(2)
            }),
        )
        .await?,
    )?;
    let expired_lease_job = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "RunnerJob",
            json!({
                "status": "Claimed",
                "origin": "Runbook",
                "runsOnGlobalRunner": true,
                "script": "echo leased",
                "stepId": "s-lease",
                "stepType": "script",
                "timeoutInMs": 60000,
                "claimDeadlineAt": now + ChronoDuration::minutes(5),
                "leaseExpiresAt": now - ChronoDuration::minutes(2)
            }),
        )
        .await?,
    )?;
    let unleased_running_job = Uuid::parse_str(
        &seed_row(
            &pool,
            &pid_str,
            "RunnerJob",
            json!({
                "status": "Running",
                "origin": "Runbook",
                "runsOnGlobalRunner": true,
                "script": "echo unleased",
                "stepId": "s-unleased",
                "stepType": "script",
                "timeoutInMs": 60000,
                "claimDeadlineAt": now + ChronoDuration::minutes(5),
                "startedAt": now - ChronoDuration::minutes(20)
            }),
        )
        .await?,
    )?;

    let timed_out = timeout_stuck_runbook_executions(&deps, &JobDeadline::none()).await?;
    assert_eq!(timed_out, 3);
    let stuck_st: String =
        sqlx::query_scalar(r#"SELECT status FROM "RunbookExecution" WHERE "_id" = $1"#)
            .bind(stuck_no_deadline)
            .fetch_one(&pool)
            .await?;
    let manual_st: String =
        sqlx::query_scalar(r#"SELECT status FROM "RunbookExecution" WHERE "_id" = $1"#)
            .bind(manual_wait)
            .fetch_one(&pool)
            .await?;
    let lease_err: Option<String> =
        sqlx::query_scalar(r#"SELECT "errorMessage" FROM "RunnerJob" WHERE "_id" = $1"#)
            .bind(expired_lease_job)
            .fetch_one(&pool)
            .await?;
    let unleased_st: String =
        sqlx::query_scalar(r#"SELECT status FROM "RunnerJob" WHERE "_id" = $1"#)
            .bind(unleased_running_job)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stuck_st, "Failed");
    assert_eq!(manual_st, "WaitingForManualStep");
    assert!(
        lease_err
            .as_deref()
            .is_some_and(|reason| reason
                .starts_with("The global Runner running this step stopped responding.")),
        "{lease_err:?}"
    );
    assert_eq!(unleased_st, "TimedOut");

    // 6. Exercise AiAndPlatformExecutor dispatch arms including unexpected job error.
    let unexpected_spec =
        find_job_spec("Probe:UpdateConnectionStatus", false).ok_or("Probe spec")?;
    let ctx = WorkerJobContext::new(
        unexpected_spec.name,
        unexpected_spec.queue,
        json!({}),
        JobDeadline::none(),
    );
    let unexpected_res = AiAndPlatformExecutor::new(deps.clone())
        .execute(unexpected_spec, &ctx)
        .await;
    assert!(matches!(unexpected_res, Err(HandlerError::Failed(_))));
    // SelfHeartbeat:Send live call (no self-heartbeat URL configured -> 0).
    let hb_res = run_spec(&deps, "SelfHeartbeat:Send").await?;
    assert_eq!(hb_res.records_processed, 0);

    // 7. DB-level error & CAS-rollback resilience under active tracing:
    //    (a) BEFORE UPDATE trigger on TelemetryIngestionKey causes protect_target_in_place and
    //        repair_target_lookup_hashes to hit update-failure paths and refuse to stamp markers;
    //    (b) BEFORE INSERT trigger on RunbookExecution causes start_scheduled_runbooks to fail
    //        before creating an execution and leave `scheduleNextRunAt` as it was;
    //    (c) BEFORE UPDATE trigger on RunnerJob causes timeout_stuck_runbook_executions to log
    //        cancel error without failing the whole sweep.
    async {
        // Re-run bad_pool error checks with tracing enabled so error log formatting runs.
        let _ = protect_target_in_place(&bad_pool, tik_target, new_secret, &JobDeadline::none())
            .await;
        let _ = repair_target_lookup_hashes(
            &bad_pool,
            tik_target,
            new_secret,
            None,
            &JobDeadline::none(),
        )
        .await;

        // Remove markers and insert a plaintext + undecryptable TelemetryIngestionKey;
        // attach a BEFORE UPDATE trigger to force UPDATE errors during ProtectAtRest!
        sqlx::query(r#"DELETE FROM "DataMigrations""#)
            .execute(&pool)
            .await?;
        let _ = seed_row(
            &pool,
            &pid_str,
            "TelemetryIngestionKey",
            json!({
                "name": "TriggerBlockedPlain",
                "secretKey": "PLAIN-TRIGGER-1",
                "keyType": "All",
                "isEnabled": true,
                "allowedOrigins": []
            }),
        )
        .await?;
        let _ = seed_row(
            &pool,
            &pid_str,
            "TelemetryIngestionKey",
            json!({
                "name": "TriggerCorruptEnc",
                "secretKey": format!("{ENCRYPTED_VALUE_PREFIX}corrupt-blob"),
                "secretKeyHash": "stale",
                "keyType": "All",
                "isEnabled": true,
                "allowedOrigins": []
            }),
        )
        .await?;
        sqlx::query(
            r#"CREATE OR REPLACE FUNCTION fail_tik_update() RETURNS trigger AS $$
               BEGIN RAISE EXCEPTION 'forced tik update error'; END;
               $$ LANGUAGE plpgsql"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"CREATE TRIGGER trig_fail_tik_update
               BEFORE UPDATE ON "TelemetryIngestionKey"
               FOR EACH ROW EXECUTE FUNCTION fail_tik_update()"#,
        )
        .execute(&pool)
        .await?;
        let _ = protect_presented_keys_at_rest(&deps, &JobDeadline::none()).await?;
        // Neither marker may be stamped when errors occurred!
        assert!(!has_data_migration_marker(&pool, PROTECTED_AT_REST_MARKER).await?);
        assert!(!has_data_migration_marker(&pool, REPAIR_LOOKUP_HASHES_MARKER).await?);
        sqlx::query(r#"DROP TRIGGER trig_fail_tik_update ON "TelemetryIngestionKey""#)
            .execute(&pool)
            .await?;

        // Force RunbookExecution INSERT error -> start_scheduled_runbooks rolls back scheduleNextRunAt!
        let cas_due = now - ChronoDuration::minutes(2);
        let rb_cas = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Runbook",
                json!({
                    "name": "CasRollbackRB",
                    "isEnabled": true,
                    "isScheduleEnabled": true,
                    "scheduleCron": "*/5 * * * *",
                    "scheduleNextRunAt": cas_due,
                    "steps": steps
                }),
            )
            .await?,
        )?;
        sqlx::query(
            r#"CREATE OR REPLACE FUNCTION fail_rbe_insert() RETURNS trigger AS $$
               BEGIN RAISE EXCEPTION 'forced rbe insert error'; END;
               $$ LANGUAGE plpgsql"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"CREATE TRIGGER trig_fail_rbe_insert
               BEFORE INSERT ON "RunbookExecution"
               FOR EACH ROW EXECUTE FUNCTION fail_rbe_insert()"#,
        )
        .execute(&pool)
        .await?;
        let cas_started = start_scheduled_runbooks(&deps, &JobDeadline::none()).await?;
        assert_eq!(cas_started, 0);
        let restored_due: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "scheduleNextRunAt" FROM "Runbook" WHERE "_id" = $1"#,
        )
        .bind(rb_cas)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            restored_due.map(|t| t.timestamp()),
            Some(cas_due.timestamp()),
            "start_scheduled_runbooks must leave scheduleNextRunAt due on insert failure"
        );
        sqlx::query(r#"DROP TRIGGER trig_fail_rbe_insert ON "RunbookExecution""#)
            .execute(&pool)
            .await?;

        // Force RunnerJob UPDATE error during timeout_stuck_runbook_executions cancel path
        let stuck_cancel_err = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "RunbookExecution",
                json!({
                    "runbookId": rb_cas,
                    "runbookNameSnapshot": "CasRollbackRB",
                    "status": "Running",
                    "stuckAfter": now - ChronoDuration::minutes(5)
                }),
            )
            .await?,
        )?;
        let _ = seed_row(
            &pool,
            &pid_str,
            "RunnerJob",
            json!({
                "runbookExecutionId": stuck_cancel_err,
                "status": "Running",
                "origin": "Runbook",
                "runsOnGlobalRunner": true,
                "script": "echo err",
                "stepId": "s-err",
                "stepType": "script",
                "timeoutInMs": 60000,
                "claimDeadlineAt": now + ChronoDuration::minutes(5)
            }),
        )
        .await?;
        sqlx::query(
            r#"CREATE OR REPLACE FUNCTION fail_rj_update() RETURNS trigger AS $$
               BEGIN RAISE EXCEPTION 'forced rj update error'; END;
               $$ LANGUAGE plpgsql"#,
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"CREATE TRIGGER trig_fail_rj_update
               BEFORE UPDATE ON "RunnerJob"
               FOR EACH ROW EXECUTE FUNCTION fail_rj_update()"#,
        )
        .execute(&pool)
        .await?;
        // First UPDATE (cancel RunnerJob) fails and logs; final UPDATE (timeout RunnerJob) propagates Err.
        let _ = timeout_stuck_runbook_executions(&deps, &JobDeadline::none()).await;
        sqlx::query(r#"DROP TRIGGER trig_fail_rj_update ON "RunnerJob""#)
            .execute(&pool)
            .await?;

        // Force enqueue failure in start_scheduled_runbook_execution!
        sqlx::query(r#"DROP TABLE IF EXISTS "ou_jobs""#)
            .execute(&pool)
            .await?;
        assert!(
            !start_scheduled_runbook_execution(
                &deps,
                pool.begin().await?,
                ScheduledRun {
                    project_id,
                    runbook_id: rb_cas,
                    runbook_name: "CasRollbackRB",
                    steps: Some(&steps),
                    trigger_details: json!({}),
                    now,
                },
            )
            .await?
        );

        // 8. Multi-page (> BATCH_LIMIT = 500) keyset pagination in BOTH
        //    `protect_target_in_place` and `repair_target_lookup_hashes`!
        sqlx::query(
            r#"INSERT INTO "TelemetryIngestionKey"
               ("_id", "createdAt", "updatedAt", version, "projectId", name, "secretKey", "keyType", "isEnabled")
               SELECT gen_random_uuid(), NOW(), NOW(), 1, $1,
                      'PagKey-' || g::text, 'PAG-SECRET-' || g::text, 'All', TRUE
               FROM generate_series(1, 505) AS g"#,
        )
        .bind(project_id)
        .execute(&pool)
        .await?;
        let (prot_written, prot_err, prot_cut) = protect_target_in_place(
            &pool,
            tik_target,
            new_secret,
            &JobDeadline::none(),
        )
        .await;
        assert!(prot_written >= 505);
        assert!(!prot_err && !prot_cut);
        // Poison hashes on all 505 rows so repair_target_lookup_hashes pages across >500 rows too!
        sqlx::query(
            r#"UPDATE "TelemetryIngestionKey" SET "secretKeyHash" = 'poison'
               WHERE "projectId" = $1 AND name LIKE 'PagKey-%'"#,
        )
        .bind(project_id)
        .execute(&pool)
        .await?;
        let (rep_written, _rep_err, rep_cut) = repair_target_lookup_hashes(
            &pool,
            tik_target,
            new_secret,
            Some(old_secret),
            &JobDeadline::none(),
        )
        .await;
        assert!(rep_written >= 505);
        assert!(!rep_cut);

        Ok::<(), Box<dyn std::error::Error>>(())
    }
    .await?;

    Ok(())
}

/// What the sweep for lost runs did with a run: its status, how often it was queued again, why it
/// failed, and how many jobs it has in the queue.
async fn swept_run(
    pool: &sqlx::PgPool,
    run: Uuid,
) -> Result<(String, i32, Option<String>, i64), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT e."status", e."requeueCount", e."failureReason",
                  (SELECT count(*) FROM "ou_jobs" j
                   WHERE j."queue" = 'Runbook' AND j."status" = 'queued'
                     AND j."payload"->>'runbookExecutionId' = e."_id"::text)
           FROM "RunbookExecution" e WHERE e."_id" = $1"#,
    )
    .bind(run)
    .fetch_one(pool)
    .await
}

/// A run is lost when it is Scheduled and nothing in the queue will ever take it up. How long it
/// waits counts from its last write: a person had it go on then, or it was started then.
#[tokio::test]
async fn a_run_whose_job_was_lost_is_queued_again_or_fails_and_says_why() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = test_deps(&pool);
    let queue = PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;
    let project = insert_project(&pool, "LostRuns", true, true)
        .await?
        .to_string();
    let runbook = json!({ "name": "Restart the API", "isEnabled": true, "steps": [] });
    let runbook = seed_row(&pool, &project, "Runbook", runbook).await?;
    let now = Utc::now();
    let seeded = |requeued: i32, created_hours_ago: i64, written_minutes_ago: i64| {
        let run = json!({
            "runbookId": runbook,
            "runbookNameSnapshot": "Restart the API",
            "status": "Scheduled",
            "requeueCount": requeued,
            "createdAt": now - ChronoDuration::hours(created_hours_ago),
            "updatedAt": now - ChronoDuration::minutes(written_minutes_ago),
        });
        let (pool, project) = (&pool, &project);
        async move {
            let id = seed_row(pool, project, "RunbookExecution", run).await?;
            Ok::<Uuid, Box<dyn std::error::Error>>(Uuid::parse_str(&id)?)
        }
    };
    let lost = seeded(0, 1, 6).await?;
    // Started thirty hours ago, and approved by a person a minute ago.
    let just_resumed = seeded(3, 30, 1).await?;
    let lost_again = seeded(3, 2, 6).await?;
    let lost_long_ago = seeded(0, 25, 24 * 60 + 1).await?;
    // Their jobs are in the queue, waiting or at work, however long.
    let still_queued = seeded(0, 30, 30 * 60).await?;
    let at_work = seeded(0, 30, 30 * 60).await?;
    queue
        .enqueue(&ou_jobs::runbook_execution_job(
            at_work,
            now,
            Duration::ZERO,
        ))
        .await?;
    let taken = queue
        .claim_next("Runbook", "worker", Duration::from_secs(120))
        .await?
        .ok_or("no job to take")?;
    queue
        .enqueue(&ou_jobs::runbook_execution_job(
            still_queued,
            now,
            Duration::ZERO,
        ))
        .await?;

    let handled = requeue_lost_scheduled_runbooks(&deps, &JobDeadline::none()).await?;
    assert_eq!(handled, 3);
    let scheduled = |requeued: i32, jobs: i64| ("Scheduled".to_string(), requeued, None, jobs);
    assert_eq!(swept_run(&pool, lost).await?, scheduled(1, 1));
    assert_eq!(swept_run(&pool, just_resumed).await?, scheduled(3, 0));
    assert_eq!(swept_run(&pool, still_queued).await?, scheduled(0, 1));
    assert_eq!(swept_run(&pool, at_work).await?, scheduled(0, 0));
    assert_eq!(
        swept_run(&pool, lost_again).await?,
        (
            "Failed".to_string(),
            3,
            Some("Queued, but no worker took this run: its job in OneUptime's queue was lost 4 times, and OneUptime stopped queuing it again. Run the runbook again.".to_string()),
            0
        )
    );
    assert_eq!(
        swept_run(&pool, lost_long_ago).await?,
        (
            "Failed".to_string(),
            0,
            Some("Queued, but no worker took this run within 24 hours: its job in OneUptime's queue was lost. Run the runbook again.".to_string()),
            0
        )
    );
    // Queuing it again is no write of the run: its wait goes on from where it began.
    let (waits_since, requeued_at): (DateTime<Utc>, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "updatedAt", "lastRequeuedAt" FROM "RunbookExecution" WHERE "_id" = $1"#,
    )
    .bind(lost)
    .fetch_one(&pool)
    .await?;
    assert!(now - waits_since > ChronoDuration::minutes(5));
    assert!(requeued_at.is_some_and(|at| at >= now - ChronoDuration::seconds(1)));

    // It has its job again, and the next pass leaves it alone. A job that ended without taking its
    // run on is as lost as one that is gone.
    assert!(queue.ack(taken.id, "worker").await?);
    let handled = requeue_lost_scheduled_runbooks(&deps, &JobDeadline::none()).await?;
    assert_eq!(handled, 1);
    assert_eq!(swept_run(&pool, lost).await?, scheduled(1, 1));
    let (status, _, reason, _) = swept_run(&pool, at_work).await?;
    assert_eq!(status, "Failed");
    assert!(reason.is_some_and(|reason| reason.contains("within 24 hours")));
    Ok(())
}

/// A runbook's next run is worked out as its save worked out the first one (`RunbookSchedule.ts`):
/// by the names of days and months, and on the clock of its zone, whatever that does that day.
#[test]
fn a_runbooks_next_run_is_read_from_its_schedule_as_its_save_reads_it() -> TestResult {
    let new_york = Some("America/New_York");
    for (cron, zone, after, next) in [
        (
            "0 9 * * MON-FRI",
            None,
            "2026-12-25T09:00:00Z",
            "2026-12-28T09:00:00Z",
        ),
        (
            "0 9 1 jan,JUL *",
            None,
            "2026-12-25T09:00:00Z",
            "2027-01-01T09:00:00Z",
        ),
        (
            "0 0 29 2 *",
            None,
            "2026-03-01T00:00:00Z",
            "2028-02-29T00:00:00Z",
        ),
        // A day of the month or a weekday that either field names. Only a bare `*` names none.
        (
            "0 9 15 * 1",
            None,
            "2026-12-25T09:00:00Z",
            "2026-12-28T09:00:00Z",
        ),
        (
            "0 9 */1 * 1",
            None,
            "2026-12-25T09:00:00Z",
            "2026-12-26T09:00:00Z",
        ),
        // The clocks skip 02:30 that night: it runs as late as the jump makes it.
        (
            "30 2 8 3 *",
            new_york,
            "2026-03-08T06:00:00Z",
            "2026-03-08T07:30:00Z",
        ),
        // They pass 01:30 twice that night: it runs the first time, and every hour's run both.
        (
            "30 1 1 11 *",
            new_york,
            "2026-11-01T05:00:00Z",
            "2026-11-01T05:30:00Z",
        ),
        (
            "30 1 1 11 *",
            new_york,
            "2026-11-01T06:00:00Z",
            "2027-11-01T05:30:00Z",
        ),
        (
            "30 * * * *",
            new_york,
            "2026-11-01T06:00:00Z",
            "2026-11-01T06:30:00Z",
        ),
    ] {
        let (after, next): (DateTime<Utc>, DateTime<Utc>) = (after.parse()?, next.parse()?);
        assert_eq!(
            compute_next_runbook_run(Some(cron), zone, after),
            Some(next),
            "{cron} after {after}"
        );
    }
    Ok(())
}

/// What a schedule's run says of its start is what Node's said (#16982): the time it was due, as
/// JavaScript writes one, that it is made up for, and that it waited for the run before it.
#[tokio::test]
async fn a_scheduled_run_says_which_time_it_is_for() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = insert_project(&pool, "Schedules", false, false).await?;
    let deps = test_deps(&pool);
    let runbook = json!({
        "name": "Back up", "isEnabled": true, "isScheduleEnabled": true,
        "scheduleCron": "0 * * * *", "scheduleOverlapPolicy": "RunAfter",
        "steps": [{ "id": "check", "title": "Check", "type": "Manual" }],
    });
    let runbook: Uuid = seed_row(&pool, &project.to_string(), "Runbook", runbook)
        .await?
        .parse()?;
    let start_at = async |due: DateTime<Utc>| -> Result<u64, Box<dyn std::error::Error>> {
        sqlx::query(r#"UPDATE "Runbook" SET "scheduleNextRunAt" = $2 WHERE "_id" = $1"#)
            .bind(runbook)
            .bind(due)
            .execute(&pool)
            .await?;
        Ok(start_scheduled_runbooks(&deps, &JobDeadline::none()).await?)
    };
    // The run that was started, which is over from then on.
    let end_run = async || -> Result<Value, Box<dyn std::error::Error>> {
        Ok(sqlx::query_scalar(
            r#"UPDATE "RunbookExecution" SET "status" = 'Completed'
               WHERE "status" = 'Scheduled' RETURNING "triggerDetails""#,
        )
        .fetch_one(&pool)
        .await?)
    };
    let written = |time: DateTime<Utc>| time.to_rfc3339_opts(SecondsFormat::Millis, true);

    let on_time = Utc::now() - ChronoDuration::seconds(30);
    assert_eq!(start_at(on_time).await?, 1);
    // The next is due while that one is at work, and starts once it is over.
    let next = Utc::now() - ChronoDuration::seconds(10);
    assert_eq!(start_at(next).await?, 0);
    assert_eq!(
        end_run().await?,
        json!({ "scheduledFor": written(on_time) })
    );
    assert_eq!(
        start_scheduled_runbooks(&deps, &JobDeadline::none()).await?,
        1
    );
    assert_eq!(
        end_run().await?,
        json!({ "scheduledFor": written(next), "waitedForPreviousRun": true })
    );
    // One that was due while no server was there.
    let missed = Utc::now() - ChronoDuration::minutes(30);
    assert_eq!(start_at(missed).await?, 1);
    assert_eq!(
        end_run().await?,
        json!({ "scheduledFor": written(missed), "isCatchUp": true })
    );
    Ok(())
}

/// 250 runbooks whose run waits for a person have a run that waits behind it. 250 others wait
/// too, not as long, and the run before theirs is over: all of these start, none of the first.
#[tokio::test]
async fn a_runbook_that_can_run_starts_whoever_else_waits() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = test_deps(&pool);
    let project = insert_project(&pool, "Busy", false, false).await?;
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let steps = json!([{ "id": "one", "title": "Check", "type": "script", "order": 1 }]);
    // Every one of them waited: the busy ones since long before the others.
    sqlx::query(
        r#"INSERT INTO "Runbook" (version, "projectId", name, slug, "isScheduleEnabled",
                                  "scheduleCron", "scheduleOverlapPolicy", "scheduleNextRunAt",
                                  "scheduleQueuedRunAt", steps)
           SELECT 1, $1, kind || ' ' || n, kind || '-' || n, true, '0 0 1 1 *', 'RunAfter',
                  now() + interval '30 days',
                  now() - (CASE kind WHEN 'busy' THEN interval '2 days' ELSE interval '1 hour' END),
                  $2
           FROM generate_series(1, 250) n, (VALUES ('busy'), ('free')) kinds (kind)"#,
    )
    .bind(project)
    .bind(&steps)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RunbookExecution" (version, "projectId", "runbookId",
                                           "runbookNameSnapshot", status)
           SELECT 1, "projectId", "_id", name,
                  CASE WHEN name LIKE 'busy%' THEN 'Waiting for Manual Step' ELSE 'Completed' END
           FROM "Runbook""#,
    )
    .execute(&pool)
    .await?;

    let started = run_spec(&deps, "Runbook:StartScheduledRuns").await?;
    assert_eq!(started.records_processed, 250);
    let still_waiting: Vec<(String, i64)> = sqlx::query_as(
        r#"SELECT split_part(name, ' ', 1), count(*) FROM "Runbook"
           WHERE "scheduleQueuedRunAt" IS NOT NULL GROUP BY 1"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(still_waiting, [("busy".to_string(), 250)]);
    let runs: Vec<(String, i64)> = sqlx::query_as(
        r#"SELECT split_part("runbookNameSnapshot", ' ', 1), count(*) FROM "RunbookExecution"
           WHERE "triggerDetails"->>'waitedForPreviousRun' = 'true' GROUP BY 1"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(runs, [("free".to_string(), 250)]);

    // The run before one of the busy ones ends: it starts with the next minute.
    sqlx::query(
        r#"UPDATE "RunbookExecution" SET status = 'Completed'
           WHERE "runbookNameSnapshot" = 'busy 250'"#,
    )
    .execute(&pool)
    .await?;
    let started = run_spec(&deps, "Runbook:StartScheduledRuns").await?;
    assert_eq!(started.records_processed, 1);
    Ok(())
}

/// The test's proxy stands between the server and oneuptime.com, and lets nothing through.
#[tokio::test]
async fn the_daily_check_in_asks_oneuptime_com_unless_it_is_turned_off() -> Result<(), TestError> {
    if !is_behind_a_proxy() {
        let test = "executors::ai_and_platform::tests::the_daily_check_in_asks_oneuptime_com_unless_it_is_turned_off";
        let asked = run_behind_a_proxy(test, "").await?;
        assert_eq!(asked, ["CONNECT oneuptime.com:443"]);
        return Ok(());
    }
    let pool = sqlx::PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
    let off = EnvSource::from_pairs([("DISABLE_INSTANCE_CHECK_IN", "true")]);
    for env in [EnvSource::new(), off] {
        let deps = test_deps(&pool).with_env(env);
        let run = run_spec(&deps, "InstanceCheckIn:CheckIn").await?;
        assert_eq!(run.records_processed, 0);
    }
    Ok(())
}

/// Regression test for #21711: when `time_out_overdue_runner_jobs` marks an overdue `RunnerJob`
/// `TimedOut` after its Runner stopped heartbeating, it immediately wakes the waiting
/// `RunbookExecution` (pulling its parked 5-minute look job forward to `now`).
#[tokio::test]
async fn overdue_runner_job_sweep_wakes_waiting_runbook_execution_immediately() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = test_deps(&pool);
    let queue = PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;
    let project = insert_project(&pool, "RunnerTimeoutWake", true, true)
        .await?
        .to_string();
    let runbook = seed_row(
        &pool,
        &project,
        "Runbook",
        json!({ "name": "Dead Runner Runbook", "isEnabled": true, "steps": [] }),
    )
    .await?;
    let now = Utc::now();
    let exec_id_str = seed_row(
        &pool,
        &project,
        "RunbookExecution",
        json!({
            "runbookId": runbook,
            "runbookNameSnapshot": "Dead Runner Runbook",
            "status": "Running",
            "stuckAfter": now + ChronoDuration::minutes(30),
        }),
    )
    .await?;
    let exec_id = Uuid::parse_str(&exec_id_str)?;

    // Park the run's next look 5 minutes out (as `engine/pass.rs` does when queuing a RunnerJob).
    queue
        .enqueue(&ou_jobs::runbook_execution_job(
            exec_id,
            now,
            Duration::from_secs(300),
        ))
        .await?;
    // Confirm the parked job is NOT claimable yet.
    assert!(
        queue
            .claim_next("Runbook", "worker-before", Duration::from_secs(60))
            .await?
            .is_none(),
        "parked look job must not be due before sweep"
    );

    // Seed an overdue RunnerJob tied to this execution (Runner died and lease expired) AND an
    // overdue AI job without a runbookExecutionId.
    let overdue_runbook_job = seed_row(
        &pool,
        &project,
        "RunnerJob",
        json!({
            "runbookExecutionId": exec_id_str,
            "stepId": "step-1",
            "stepType": "Bash",
            "script": "echo hi",
            "origin": "Runbook",
            "status": "Running",
            "timeoutInMs": 30_000,
            "createdAt": now - ChronoDuration::minutes(2),
            "claimDeadlineAt": now + ChronoDuration::minutes(5),
            "leaseExpiresAt": now - ChronoDuration::seconds(60),
            "runsOnGlobalRunner": false,
        }),
    )
    .await?;
    let overdue_ai_job = seed_row(
        &pool,
        &project,
        "RunnerJob",
        json!({
            "stepId": "ai-1",
            "stepType": "Bash",
            "script": "echo hi",
            "origin": "AiInvestigation",
            "status": "Running",
            "timeoutInMs": 30_000,
            "createdAt": now - ChronoDuration::minutes(2),
            "claimDeadlineAt": now + ChronoDuration::minutes(5),
            "leaseExpiresAt": now - ChronoDuration::seconds(60),
            "runsOnGlobalRunner": false,
        }),
    )
    .await?;

    let handled = timeout_stuck_runbook_executions(&deps, &JobDeadline::none()).await?;
    assert_eq!(handled, 2);

    // Both overdue jobs are now TimedOut.
    for job_id in [&overdue_runbook_job, &overdue_ai_job] {
        let status: String =
            sqlx::query_scalar(r#"SELECT "status" FROM "RunnerJob" WHERE "_id" = $1::uuid"#)
                .bind(job_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(status, "TimedOut");
    }

    // The waiting RunbookExecution's job is now due immediately!
    let claimed = queue
        .claim_next("Runbook", "worker-after", Duration::from_secs(60))
        .await?
        .ok_or("expected Runbook:Execute job to be woken immediately after RunnerJob timeout")?;
    assert_eq!(
        claimed.payload["runbookExecutionId"].as_str(),
        Some(exec_id_str.as_str())
    );
    Ok(())
}
