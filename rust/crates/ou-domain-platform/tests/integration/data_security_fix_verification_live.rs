//! Live PostgreSQL + ClickHouse integration tests for Data Security production fix verification
//! (`TelemetryLeakFixWatch`, `StoreConfigurationFixWatch`, `DataSecurityIssueResolutions`,
//! `DataSecurityFixNotAppliedNotice`), the `DataSecurityIssuePullRequest` create hook
//! (`DataSecurityLinkedFixes::start_following`), and `SecurityCases:FollowLinkedPullRequests`
//! following Data Security linked pull requests.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Timelike, Utc};
use ou_ai::code_fix::fix_production::verifier::{FixProductionVerifier, VerifierRun};
use ou_cache::LocalCacheBackend;
use ou_code_host::linked_pull_requests::{
    LinkedPullRequestReadProblem, LinkedPullRequestState, LinkedPullRequestStates, LinkedRepository,
};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, RealtimeEvent,
    RealtimeEventEmitter, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_platform::data_security::checks::SENSITIVE_DATA_IN_TELEMETRY;
use ou_domain_platform::data_security::fix_not_applied_notice::{FixNotApplied, NotAppliedIssue};
use ou_domain_platform::data_security::fix_verification::telemetry_leak_watch;
use ou_domain_platform::data_security::fix_verification::LiveDataSecurityFixVerifier;
use ou_domain_platform::data_security::issue_resolutions::ResolutionFix;
use ou_domain_platform::data_security::jobs::EVALUATE_PROJECT_JOB;
use ou_domain_platform::data_security::kinds::{kind, provider, telemetry_store_key};
use ou_domain_platform::data_security::linked_fixes::{
    DataSecurityLinkedFixStarter, DataSecurityLinkedFixStarterRelay, DataSecurityLinkedFixes,
};
use ou_domain_platform::security_case_pull_request_follower::{
    SecurityCasePullRequestFollower, FOLLOW_LINKED_PULL_REQUESTS_JOB,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_jobs::PgJobQueue;
use ou_model_hooks::DashboardUrl;
use ou_notifications::test_mail::TestMail;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::owed_notices::Notice as _;
use ou_workers::testing::run_owed_notices;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
type HostAnswer = Result<LinkedPullRequestState, LinkedPullRequestReadProblem>;

const FIX_SHA: &str = "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b";

#[derive(Debug, Default)]
struct FakeHosts {
    answers: Mutex<HashMap<i64, HostAnswer>>,
}

impl FakeHosts {
    fn answer(&self, number: i64, answer: HostAnswer) {
        self.answers.lock().insert(number, answer);
    }
}

#[async_trait]
impl LinkedPullRequestStates for FakeHosts {
    async fn read_state(&self, _repository: &LinkedRepository, number: i64) -> HostAnswer {
        self.answers
            .lock()
            .get(&number)
            .cloned()
            .unwrap_or(Ok(LinkedPullRequestState {
                state: PullRequestState::Open,
                merge_commit_sha: None,
                merged_at: None,
            }))
    }
}

#[derive(Debug, Default)]
struct RecordingRealtime {
    events: Mutex<Vec<RealtimeEvent>>,
}

impl RecordingRealtime {
    fn take(&self) -> Vec<RealtimeEvent> {
        std::mem::take(&mut *self.events.lock())
    }
}

#[async_trait]
impl RealtimeEventEmitter for RecordingRealtime {
    async fn emit_realtime(&self, event: RealtimeEvent) {
        self.events.lock().push(event);
    }
}

fn dashboard_url() -> DashboardUrl {
    DashboardUrl::new(true, "app.example.com")
}

fn build_plain_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))
}

fn precise(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

fn to_the_second(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

fn truncate_to_hour(at: DateTime<Utc>) -> DateTime<Utc> {
    at.with_minute(0)
        .and_then(|t| t.with_second(0))
        .and_then(|t| t.with_nanosecond(0))
        .unwrap_or(at)
}

async fn insert_project_and_repo(pool: &PgPool) -> TestResult<(Uuid, Uuid, Uuid)> {
    let project_id = Uuid::new_v4();
    let service_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isBlocked")
           VALUES ($1, 1, 'Acme', $2, false)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'checkout', $3)"#,
    )
    .bind(service_id)
    .bind(project_id)
    .bind(format!("checkout-{service_id}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository"
               ("_id", "version", "projectId", "name", "slug", "organizationName",
                "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId")
           VALUES ($1, 1, $2, 'checkout', $3, 'acme', 'checkout', 'GitHub', '4242')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("checkout-repo-{repo_id}"))
    .execute(pool)
    .await?;
    Ok((project_id, service_id, repo_id))
}

async fn insert_member(
    pool: &PgPool,
    project_id: Uuid,
    team_id: Uuid,
    email: &str,
    name: &str,
) -> TestResult<Uuid> {
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(user_id)
    .bind(email)
    .bind(name)
    .bind(format!("user-{user_id}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(user_id)
}

async fn insert_deploy(
    ch: &ClickHouseClient,
    project_id: Uuid,
    service_id: Uuid,
    at: DateTime<Utc>,
    commit_sha: &str,
    version: &str,
) -> TestResult {
    let row = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project_id.to_string(),
        "primaryEntityId": service_id.to_string(),
        "primaryEntityType": "OpenTelemetry",
        "time": precise(at),
        "eventType": "deployment",
        "title": "Deploy",
        "attributes": {
            "git.commit.sha": commit_sha,
            "service.version": version,
        },
        "retentionDate": to_the_second(at + Duration::days(365)),
        "createdAt": to_the_second(at),
    });
    ch.insert_json_each_row_bytes("ChangeEventV1Local", format!("{row}\n").as_bytes())
        .await?;
    Ok(())
}

async fn insert_log_rows(
    ch: &ClickHouseClient,
    project_id: Uuid,
    service_id: Uuid,
    version: &str,
    times: &[DateTime<Utc>],
    body: &str,
    extra_attrs: &Map<String, Value>,
) -> TestResult {
    let mut lines = String::new();
    for at in times {
        let mut attrs = Map::new();
        attrs.insert("service.version".to_string(), json!(version));
        for (k, v) in extra_attrs {
            attrs.insert(k.clone(), v.clone());
        }
        let row = json!({
            "projectId": project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(*at),
            "timeUnixNano": u64::try_from(at.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
            "severityText": "INFO",
            "severityNumber": 9,
            "attributes": attrs,
            "body": body,
            "traceId": "",
            "spanId": "",
            "observedTimeUnixNano": u64::try_from(at.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
            "retentionDate": format_clickhouse_datetime(*at + Duration::days(30)),
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(*at),
        });
        lines.push_str(&row.to_string());
        lines.push('\n');
    }
    ch.insert_json_each_row_bytes("LogItemV3Local", lines.as_bytes())
        .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn insert_scrub_value_count(
    ch: &ClickHouseClient,
    project_id: Uuid,
    rule_id: Uuid,
    service_id: Uuid,
    service_version: &str,
    hour: DateTime<Utc>,
    value_count: u64,
    last_changed_at: DateTime<Utc>,
) -> TestResult {
    let row = json!({
        "projectId": project_id.to_string(),
        "scrubRuleId": rule_id.to_string(),
        "signal": "logs",
        "serviceId": service_id.to_string(),
        "serviceVersion": service_version,
        "hour": to_the_second(truncate_to_hour(hour)),
        "valueCount": value_count,
        "lastChangedAt": to_the_second(last_changed_at),
    });
    ch.insert_json_each_row_bytes("ScrubRuleValueCountV1Local", format!("{row}\n").as_bytes())
        .await?;
    Ok(())
}

async fn take_queued_job_names(pool: &PgPool) -> TestResult<Vec<(String, Value)>> {
    let payloads: Vec<Value> = sqlx::query_scalar(r#"DELETE FROM "ou_jobs" RETURNING "payload""#)
        .fetch_all(pool)
        .await?;
    Ok(payloads
        .into_iter()
        .map(|payload| {
            let name = payload
                .get("jobName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let data = payload.get("data").cloned().unwrap_or(Value::Null);
            (name, data)
        })
        .collect())
}

async fn issue_feed_events(pool: &PgPool, issue_id: Uuid) -> TestResult<Vec<(String, String)>> {
    let rows = sqlx::query(
        r#"SELECT "dataSecurityIssueFeedEventType", "feedInfoInMarkdown"
           FROM "DataSecurityIssueFeed"
           WHERE "dataSecurityIssueId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(issue_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push((
            row.try_get::<Option<String>, _>("dataSecurityIssueFeedEventType")?
                .unwrap_or_default(),
            row.try_get::<Option<String>, _>("feedInfoInMarkdown")?
                .unwrap_or_default(),
        ));
    }
    Ok(out)
}

async fn store_feed_events(pool: &PgPool, store_id: Uuid) -> TestResult<Vec<(String, String)>> {
    let rows = sqlx::query(
        r#"SELECT "dataStoreFeedEventType", "feedInfoInMarkdown"
           FROM "DataStoreFeed"
           WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(store_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push((
            row.try_get::<Option<String>, _>("dataStoreFeedEventType")?
                .unwrap_or_default(),
            row.try_get::<Option<String>, _>("feedInfoInMarkdown")?
                .unwrap_or_default(),
        ));
    }
    Ok(out)
}

#[tokio::test]
async fn telemetry_leak_fix_covered_by_scrub_rule_is_verified_and_hourly_rewatch_catches_regression(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let (project_id, service_id, repo_id) = insert_project_and_repo(&pool).await?;
    let store_id = Uuid::new_v4();
    let finding_id = Uuid::new_v4();
    let issue_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let pr_id = Uuid::new_v4();

    let now = Utc::now();
    let merged_at = now - Duration::hours(30);
    let deployed_at = merged_at + Duration::hours(1);
    let last_seen_at = merged_at - Duration::hours(3);

    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId")
           VALUES ($1, 1, $2, 'checkout logs', $3, $4, $5)"#,
    )
    .bind(store_id)
    .bind(project_id)
    .bind(telemetry_store_key(&service_id.to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS)
    .bind(service_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "LogScrubRule"
               ("_id", "version", "projectId", "name", "patternType", "scrubAction",
                "fieldsToScrub", "isEnabled", "sortOrder")
           VALUES ($1, 1, $2, 'Scrub user email', 'email', 'mask', 'both', true, 1)"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataStoreFinding"
               ("_id", "version", "projectId", "dataStoreId", "findingKey",
                "dataTypeId", "dataTypeName", "location", "confidence", "matchCount",
                "lastSeenAt", "isSuppressed", "isScrubbed")
           VALUES ($1, 1, $2, $3, 'log-email', 'email-address', 'Email address',
                   'attributes.user.email', 'High', 10, $4, false, true)"#,
    )
    .bind(finding_id)
    .bind(project_id)
    .bind(store_id)
    .bind(last_seen_at)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue"
               ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                "title", "severity", "status")
           VALUES ($1, 1, $2, $3, 'issue-leak-1', $4, 'Email address in checkout logs', 'High', 'Open')"#,
    )
    .bind(issue_id)
    .bind(project_id)
    .bind(store_id)
    .bind(SENSITIVE_DATA_IN_TELEMETRY)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIRun"
               ("_id", "version", "projectId", "runType", "codeFixTaskType", "status", "taskContext",
                "triggeredByDataSecurityIssueId")
           VALUES ($1, 1, $2, 'CodeFix', 'FixSensitiveDataInTelemetry', 'Completed', $3, $4)"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(json!({
        "telemetryLeakFix": {
            "serviceId": service_id.to_string(),
            "request": "Stop logging user email in checkout",
            "leaks": [{
                "dataTypeId": "email-address",
                "dataTypeName": "Email address",
                "location": "attributes.user.email",
                "issueId": issue_id.to_string(),
            }],
        }
    }))
    .bind(issue_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest"
               ("_id", "version", "projectId", "codeRepositoryId", "aiRunId", "title",
                "pullRequestNumber", "pullRequestUrl", "pullRequestState",
                "repoOrganizationName", "repoName", "mergeCommitSha", "mergedAt",
                "productionCheck", "productionStatus", "productionStatusAt")
           VALUES ($1, 1, $2, $3, $4, 'Stop logging email', 41,
                   'https://github.com/acme/checkout/pull/41', 'merged',
                   'acme', 'checkout', $5, $6, 'TelemetryLeak', 'AwaitingDeploy', $6)"#,
    )
    .bind(pr_id)
    .bind(project_id)
    .bind(repo_id)
    .bind(run_id)
    .bind(FIX_SHA)
    .bind(merged_at)
    .execute(&pool)
    .await?;

    // Baseline hour before merge: old version 1.0.0 had scrub rule hits + log traffic.
    let baseline_hour = truncate_to_hour(last_seen_at);
    insert_scrub_value_count(
        &ch,
        project_id,
        rule_id,
        service_id,
        "1.0.0",
        baseline_hour,
        24,
        baseline_hour + Duration::minutes(30),
    )
    .await?;
    let before_times: Vec<DateTime<Utc>> = (0..120)
        .map(|i| baseline_hour + Duration::seconds(i * 20))
        .collect();
    insert_log_rows(
        &ch,
        project_id,
        service_id,
        "1.0.0",
        &before_times,
        "checkout completed",
        &Map::new(),
    )
    .await?;

    // Deploy of FIX_SHA shipping version 1.1.0, followed by clean traffic with ZERO scrub hits.
    insert_deploy(&ch, project_id, service_id, deployed_at, FIX_SHA, "1.1.0").await?;
    let after_times: Vec<DateTime<Utc>> = (0..120)
        .map(|i| deployed_at + Duration::hours(2) + Duration::seconds(i * 30))
        .collect();
    insert_log_rows(
        &ch,
        project_id,
        service_id,
        "1.1.0",
        &after_times,
        "checkout completed",
        &Map::new(),
    )
    .await?;

    let service = build_plain_service(&pool);
    let ds_verifier = Arc::new(LiveDataSecurityFixVerifier::new(pool.clone()));
    let verifier = FixProductionVerifier::new(pool.clone(), service, ch.clone())
        .with_cache(Arc::new(LocalCacheBackend::new(64)))
        .with_data_security(ds_verifier);

    let report = verifier.verify_all(&|| false).await?;
    assert_eq!((report.checked, report.failed), (1, 0), "{report:?}");

    let pr_row = sqlx::query(
        r#"SELECT "productionStatus", "productionSummary", "deployedVersion"
           FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(pr_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        pr_row
            .try_get::<Option<String>, _>("productionStatus")?
            .as_deref(),
        Some("Verified")
    );
    assert_eq!(
        pr_row
            .try_get::<Option<String>, _>("deployedVersion")?
            .as_deref(),
        Some("1.1.0")
    );

    // Issue resolved as FixedInCode with kept scrub rule named, finding.fixedAt stamped!
    let issue_row = sqlx::query(
        r#"SELECT "status", "resolution", "resolutionDetails"
           FROM "DataSecurityIssue" WHERE "_id" = $1"#,
    )
    .bind(issue_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        issue_row.try_get::<Option<String>, _>("status")?.as_deref(),
        Some("Resolved")
    );
    assert_eq!(
        issue_row
            .try_get::<Option<String>, _>("resolution")?
            .as_deref(),
        Some("FixedInCode")
    );
    let details: Value = issue_row
        .try_get::<Option<Value>, _>("resolutionDetails")?
        .unwrap_or(Value::Null);
    assert_eq!(details["fix"]["number"], json!(41));
    assert_eq!(details["fix"]["version"], json!("1.1.0"));
    assert_eq!(details["scrubRules"][0]["name"], json!("Scrub user email"));

    let fixed_at: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "fixedAt" FROM "DataStoreFinding" WHERE "_id" = $1"#)
            .bind(finding_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        fixed_at.is_some(),
        "expected DataStoreFinding.fixedAt to be stamped"
    );

    let issue_events = issue_feed_events(&pool, issue_id).await?;
    assert!(
        issue_events.iter().any(|(kind, _)| kind == "FixShipped"),
        "expected FixShipped on issue timeline: {issue_events:?}"
    );
    assert!(
        issue_events
            .iter()
            .any(|(kind, md)| kind == "FixVerified" && md.contains("Scrub user email")),
        "expected FixVerified mentioning kept rule: {issue_events:?}"
    );
    let store_events = store_feed_events(&pool, store_id).await?;
    assert!(
        store_events
            .iter()
            .any(|(kind, _)| kind == "IssueFixVerified"),
        "expected IssueFixVerified on store timeline: {store_events:?}"
    );
    let queued = take_queued_job_names(&pool).await?;
    assert!(
        queued.iter().any(|(name, _)| name == EVALUATE_PROJECT_JOB),
        "expected DataSecurity:EvaluateProject queued: {queued:?}"
    );

    // Now simulate the leak coming back in the verified version 1.1.0 after verification!
    let regressed_at = now + Duration::hours(2);
    insert_scrub_value_count(
        &ch,
        project_id,
        rule_id,
        service_id,
        "1.1.0",
        truncate_to_hour(regressed_at),
        5,
        regressed_at,
    )
    .await?;

    // Two more verified fixes, one in front of it and one behind, and time for one in each run:
    // the second run goes on where the first one stopped, and comes to it (#17772).
    for id in [Uuid::from_u128(1), Uuid::from_u128(u128::MAX)] {
        sqlx::query(
            r#"INSERT INTO "AIAgentTaskPullRequest"
               SELECT (jsonb_populate_record(fix, jsonb_build_object('_id', $2::uuid,
                           'productionBaseline', NULL))).*
               FROM "AIAgentTaskPullRequest" fix WHERE fix."_id" = $1"#,
        )
        .bind(pr_id)
        .bind(id)
        .execute(&pool)
        .await?;
    }
    // The first check of an hour watches as well, and leaves its place in the cache: these runs
    // start with an empty one, whatever time it is.
    let verifier = verifier.with_cache(Arc::new(LocalCacheBackend::new(64)));
    for _ in 0..2 {
        let looked_at = AtomicUsize::new(0);
        let left = telemetry_leak_watch::watch_verified_fixes(
            &verifier,
            &mut VerifierRun::new(regressed_at + Duration::minutes(10)),
            Instant::now(),
            &|| looked_at.fetch_add(1, Ordering::Relaxed) > 0,
        )
        .await;
        assert_eq!(left, 2);
    }

    // The PR stays Verified (it fixed 1.1.0), while the issue records `regression` (version 1.1.0),
    // clears `DataStoreFinding.fixedAt`, writes `IssueFixRegressed` on the store timeline, and
    // queues `DataSecurity:EvaluateProject` to reopen the issue!
    let pr_after: Option<String> = sqlx::query_scalar(
        r#"SELECT "productionStatus" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(pr_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pr_after.as_deref(), Some("Verified"));

    let fixed_at_after: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "fixedAt" FROM "DataStoreFinding" WHERE "_id" = $1"#)
            .bind(finding_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        fixed_at_after.is_none(),
        "expected DataStoreFinding.fixedAt to be cleared on regression"
    );

    let details_after: Value = sqlx::query_scalar(
        r#"SELECT "resolutionDetails" FROM "DataSecurityIssue" WHERE "_id" = $1"#,
    )
    .bind(issue_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        details_after["regression"]["version"],
        json!("1.1.0"),
        "expected regression recorded on resolutionDetails: {details_after}"
    );
    let store_events_after = store_feed_events(&pool, store_id).await?;
    assert!(
        store_events_after
            .iter()
            .any(|(kind, md)| kind == "IssueFixRegressed" && md.contains("came back")),
        "expected IssueFixRegressed came-back note on store timeline: {store_events_after:?}"
    );
    let queued_after = take_queued_job_names(&pool).await?;
    assert!(
        queued_after
            .iter()
            .any(|(name, _)| name == EVALUATE_PROJECT_JOB),
        "expected re-evaluation queued after regression: {queued_after:?}"
    );
    Ok(())
}

#[tokio::test]
async fn telemetry_leak_uncovered_place_detects_regression_and_thin_traffic_is_unverifiable(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let (project_id, service_id, repo_id) = insert_project_and_repo(&pool).await?;
    let service_thin = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'thin-svc', $3)"#,
    )
    .bind(service_thin)
    .bind(project_id)
    .bind(format!("thin-svc-{service_thin}"))
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let merged_at = now - Duration::hours(30);
    let deployed_at = merged_at + Duration::hours(1);
    let last_seen_at = merged_at - Duration::hours(3);

    // Store 1 (uncovered place): no scrub rule covers attributes.user.email, and new version still logs an email.
    let store_id = Uuid::new_v4();
    let issue_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let pr_regressed = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId")
           VALUES ($1, 1, $2, 'checkout logs', $3, $4, $5)"#,
    )
    .bind(store_id)
    .bind(project_id)
    .bind(telemetry_store_key(&service_id.to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS)
    .bind(service_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding"
               ("_id", "version", "projectId", "dataStoreId", "findingKey",
                "dataTypeId", "dataTypeName", "location", "confidence", "matchCount",
                "lastSeenAt", "isSuppressed", "isScrubbed")
           VALUES ($1, 1, $2, $3, 'uncovered-email', 'email-address', 'Email address',
                   'attributes.user.email', 'High', 10, $4, false, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(store_id)
    .bind(last_seen_at)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue"
               ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                "title", "severity", "status")
           VALUES ($1, 1, $2, $3, 'issue-uncovered', $4, 'Email in logs', 'High', 'Open')"#,
    )
    .bind(issue_id)
    .bind(project_id)
    .bind(store_id)
    .bind(SENSITIVE_DATA_IN_TELEMETRY)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "codeFixTaskType", "status", "triggeredByDataSecurityIssueId")
           VALUES ($1, 1, $2, 'CodeFix', 'FixSensitiveDataInTelemetry', 'Completed', $3)"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(issue_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest"
               ("_id", "version", "projectId", "codeRepositoryId", "aiRunId", "title",
                "pullRequestNumber", "pullRequestUrl", "pullRequestState",
                "repoOrganizationName", "repoName", "mergeCommitSha", "mergedAt",
                "productionCheck", "productionStatus", "productionStatusAt")
           VALUES ($1, 1, $2, $3, $4, 'Drop user email from logs', 42,
                   'https://github.com/acme/checkout/pull/42', 'merged',
                   'acme', 'checkout', $5, $6, 'TelemetryLeak', 'AwaitingDeploy', $6)"#,
    )
    .bind(pr_regressed)
    .bind(project_id)
    .bind(repo_id)
    .bind(run_id)
    .bind(FIX_SHA)
    .bind(merged_at)
    .execute(&pool)
    .await?;

    let baseline_hour = truncate_to_hour(last_seen_at);
    let mut email_attrs = Map::new();
    email_attrs.insert("user.email".to_string(), json!("alice@acme.io"));
    let before_times: Vec<DateTime<Utc>> = (0..100)
        .map(|i| baseline_hour + Duration::seconds(i * 20))
        .collect();
    insert_log_rows(
        &ch,
        project_id,
        service_id,
        "1.0.0",
        &before_times,
        "processed order",
        &email_attrs,
    )
    .await?;
    insert_deploy(&ch, project_id, service_id, deployed_at, FIX_SHA, "1.2.0").await?;
    let mut leaked_after = Map::new();
    leaked_after.insert("user.email".to_string(), json!("bob@acme.io"));
    let after_times: Vec<DateTime<Utc>> = (0..10)
        .map(|i| deployed_at + Duration::hours(2) + Duration::seconds(i * 30))
        .collect();
    insert_log_rows(
        &ch,
        project_id,
        service_id,
        "1.2.0",
        &after_times,
        "processed order",
        &leaked_after,
    )
    .await?;

    // Store 2 (thin/no traffic before merge): should settle as Unverifiable.
    let store_thin = Uuid::new_v4();
    let issue_thin = Uuid::new_v4();
    let run_thin = Uuid::new_v4();
    let pr_thin = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId")
           VALUES ($1, 1, $2, 'thin logs', $3, $4, $5)"#,
    )
    .bind(store_thin)
    .bind(project_id)
    .bind(telemetry_store_key(&service_thin.to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS)
    .bind(service_thin)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding"
               ("_id", "version", "projectId", "dataStoreId", "findingKey",
                "dataTypeId", "dataTypeName", "location", "confidence", "matchCount",
                "lastSeenAt", "isSuppressed", "isScrubbed")
           VALUES ($1, 1, $2, $3, 'thin-email', 'email-address', 'Email address',
                   'attributes.user.email', 'High', 10, $4, false, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(store_thin)
    .bind(last_seen_at)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue"
               ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                "title", "severity", "status")
           VALUES ($1, 1, $2, $3, 'issue-thin', $4, 'Email in thin logs', 'High', 'Open')"#,
    )
    .bind(issue_thin)
    .bind(project_id)
    .bind(store_thin)
    .bind(SENSITIVE_DATA_IN_TELEMETRY)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "codeFixTaskType", "status", "triggeredByDataSecurityIssueId")
           VALUES ($1, 1, $2, 'CodeFix', 'FixSensitiveDataInTelemetry', 'Completed', $3)"#,
    )
    .bind(run_thin)
    .bind(project_id)
    .bind(issue_thin)
    .execute(&pool)
    .await?;
    let thin_merged_at = now - Duration::days(9);
    let thin_last_seen = thin_merged_at - Duration::hours(2);
    let thin_baseline_hour = truncate_to_hour(thin_last_seen);
    let thin_deployed_at = thin_merged_at + Duration::hours(1);
    sqlx::query(r#"UPDATE "DataStoreFinding" SET "lastSeenAt" = $2 WHERE "dataStoreId" = $1"#)
        .bind(store_thin)
        .bind(thin_last_seen)
        .execute(&pool)
        .await?;
    // Old version sent 100 logs in the leak's hour, while the deployed version sent only 5 logs
    // across 9 days -> past max_watch_days (7) with too little traffic -> Unverifiable!
    let thin_before_times: Vec<DateTime<Utc>> = (0..100)
        .map(|i| thin_baseline_hour + Duration::seconds(i * 20))
        .collect();
    insert_log_rows(
        &ch,
        project_id,
        service_thin,
        "1.0.0",
        &thin_before_times,
        "thin baseline",
        &Map::new(),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest"
               ("_id", "version", "projectId", "codeRepositoryId", "aiRunId", "title",
                "pullRequestNumber", "pullRequestUrl", "pullRequestState",
                "repoOrganizationName", "repoName", "mergeCommitSha", "mergedAt",
                "productionCheck", "productionStatus", "productionStatusAt")
           VALUES ($1, 1, $2, $3, $4, 'Drop email in thin svc', 43,
                   'https://github.com/acme/checkout/pull/43', 'merged',
                   'acme', 'checkout', $5, $6, 'TelemetryLeak', 'AwaitingDeploy', $6)"#,
    )
    .bind(pr_thin)
    .bind(project_id)
    .bind(repo_id)
    .bind(run_thin)
    .bind(FIX_SHA)
    .bind(thin_merged_at)
    .execute(&pool)
    .await?;
    insert_deploy(
        &ch,
        project_id,
        service_thin,
        thin_deployed_at,
        FIX_SHA,
        "1.2.0",
    )
    .await?;
    let thin_after_times: Vec<DateTime<Utc>> = (0..5)
        .map(|i| thin_deployed_at + Duration::hours(2) + Duration::seconds(i * 30))
        .collect();
    insert_log_rows(
        &ch,
        project_id,
        service_thin,
        "1.2.0",
        &thin_after_times,
        "thin after deploy",
        &Map::new(),
    )
    .await?;

    let service = build_plain_service(&pool);
    let ds_verifier = Arc::new(LiveDataSecurityFixVerifier::new(pool.clone()));
    let verifier = FixProductionVerifier::new(pool.clone(), service, ch.clone())
        .with_data_security(ds_verifier);

    let report = verifier.verify_all(&|| false).await?;
    assert_eq!((report.checked, report.failed), (2, 0), "{report:?}");

    let status_regressed: Option<String> = sqlx::query_scalar(
        r#"SELECT "productionStatus" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(pr_regressed)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status_regressed.as_deref(), Some("Regressed"));

    let issue_status: Option<String> =
        sqlx::query_scalar(r#"SELECT "status" FROM "DataSecurityIssue" WHERE "_id" = $1"#)
            .bind(issue_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(issue_status.as_deref(), Some("Open"));

    let reg_events = issue_feed_events(&pool, issue_id).await?;
    assert!(
        reg_events.iter().any(|(kind, _)| kind == "FixRegressed"),
        "expected FixRegressed timeline note: {reg_events:?}"
    );

    let status_thin: Option<String> = sqlx::query_scalar(
        r#"SELECT "productionStatus" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(pr_thin)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status_thin.as_deref(), Some("Unverifiable"));
    Ok(())
}

#[tokio::test]
async fn store_configuration_fix_queues_read_verifies_and_emails_when_not_applied() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let (project_id, _service_id, repo_id) = insert_project_and_repo(&pool).await?;
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Infra', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("infra-{team_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "scope", "isBlockPermission")
           VALUES ($1, 1, $2, $3, 'ReadDataStore', 'All', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(&pool)
    .await?;
    let owner_id = insert_member(&pool, project_id, team_id, "owner@acme.io", "Owner").await?;
    let author_id = insert_member(&pool, project_id, team_id, "author@acme.io", "Author").await?;

    let cloud_conn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "isEnabled")
           VALUES ($1, 1, $2, 'AWS Prod', 'aws', '{}', true)"#,
    )
    .bind(cloud_conn_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let merged_recent = now - Duration::hours(2);
    let merged_old = now - Duration::hours(30);

    // Fix A: recently merged S3 bucket fix. First check queues ReadConnection & posts FixShipped.
    let bucket_a = Uuid::new_v4();
    let issue_a = Uuid::new_v4();
    let run_a = Uuid::new_v4();
    let pr_a = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore"
               ("_id", "version", "projectId", "name", "storeKey", "kind", "provider",
                "cloudConnectionId", "cloudAccountNumber")
           VALUES ($1, 1, $2, 'prod-backups', 'cloud:aws:s3:prod-backups', $3, $4, $5, '123456789012')"#,
    )
    .bind(bucket_a)
    .bind(project_id)
    .bind(kind::AWS_S3_BUCKET)
    .bind(provider::AWS)
    .bind(cloud_conn_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue"
               ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                "title", "severity", "status")
           VALUES ($1, 1, $2, $3, 'issue-bucket-a', 'public-read', 'Bucket allows public read', 'Critical', 'Open')"#,
    )
    .bind(issue_a)
    .bind(project_id)
    .bind(bucket_a)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun"
               ("_id", "version", "projectId", "runType", "codeFixTaskType", "status", "userId",
                "triggeredByDataSecurityIssueId")
           VALUES ($1, 1, $2, 'CodeFix', 'FixInfrastructureCode', 'Completed', $3, $4)"#,
    )
    .bind(run_a)
    .bind(project_id)
    .bind(author_id)
    .bind(issue_a)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest"
               ("_id", "version", "projectId", "codeRepositoryId", "aiRunId", "title",
                "pullRequestNumber", "pullRequestUrl", "pullRequestState",
                "repoOrganizationName", "repoName", "mergeCommitSha", "mergedAt",
                "productionCheck", "productionStatus", "productionStatusAt")
           VALUES ($1, 1, $2, $3, $4, 'Block public bucket read', 51,
                   'https://github.com/acme/checkout/pull/51', 'merged',
                   'acme', 'checkout', $5, $6, 'StoreConfiguration', 'AwaitingDeploy', $6)"#,
    )
    .bind(pr_a)
    .bind(project_id)
    .bind(repo_id)
    .bind(run_a)
    .bind(FIX_SHA)
    .bind(merged_recent)
    .execute(&pool)
    .await?;

    // Fix B: merged 30h ago, fresh store read happened 26h after merge, issue STILL open -> email owners + author once!
    let bucket_b = Uuid::new_v4();
    let issue_b = Uuid::new_v4();
    let run_b = Uuid::new_v4();
    let pr_b = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore"
               ("_id", "version", "projectId", "name", "storeKey", "kind", "provider",
                "cloudConnectionId", "cloudAccountNumber", "configurationReadAt")
           VALUES ($1, 1, $2, 'analytics-exports', 'cloud:aws:s3:analytics-exports', $3, $4, $5,
                   '123456789012', $6)"#,
    )
    .bind(bucket_b)
    .bind(project_id)
    .bind(kind::AWS_S3_BUCKET)
    .bind(provider::AWS)
    .bind(cloud_conn_id)
    .bind(merged_old + Duration::hours(26))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreOwnerUser" ("version", "projectId", "userId", "dataStoreId", "isOwnerNotified")
           VALUES (1, $1, $2, $3, true)"#,
    )
    .bind(project_id)
    .bind(owner_id)
    .bind(bucket_b)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue"
               ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                "title", "severity", "status")
           VALUES ($1, 1, $2, $3, 'issue-bucket-b', 'public-read', 'Bucket allows public read', 'Critical', 'Open')"#,
    )
    .bind(issue_b)
    .bind(project_id)
    .bind(bucket_b)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun"
               ("_id", "version", "projectId", "runType", "codeFixTaskType", "status", "userId",
                "triggeredByDataSecurityIssueId")
           VALUES ($1, 1, $2, 'CodeFix', 'FixInfrastructureCode', 'Completed', $3, $4)"#,
    )
    .bind(run_b)
    .bind(project_id)
    .bind(author_id)
    .bind(issue_b)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest"
               ("_id", "version", "projectId", "codeRepositoryId", "aiRunId", "title",
                "pullRequestNumber", "pullRequestUrl", "pullRequestState",
                "repoOrganizationName", "repoName", "mergeCommitSha", "mergedAt",
                "productionCheck", "productionStatus", "productionStatusAt")
           VALUES ($1, 1, $2, $3, $4, 'Block exports public read', 52,
                   'https://github.com/acme/checkout/pull/52', 'merged',
                   'acme', 'checkout', $5, $6, 'StoreConfiguration', 'AwaitingDeploy', $6)"#,
    )
    .bind(pr_b)
    .bind(project_id)
    .bind(repo_id)
    .bind(run_b)
    .bind(FIX_SHA)
    .bind(merged_old)
    .execute(&pool)
    .await?;

    // Fix C: merged 30h ago, NOT yet read since the day mark -> queues DataSecurity:ReadConnection!
    let bucket_c = Uuid::new_v4();
    let issue_c = Uuid::new_v4();
    let run_c = Uuid::new_v4();
    let pr_c = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore"
               ("_id", "version", "projectId", "name", "storeKey", "kind", "provider",
                "cloudConnectionId", "cloudAccountNumber")
           VALUES ($1, 1, $2, 'archive-staging', 'cloud:aws:s3:archive-staging', $3, $4, $5, '123456789012')"#,
    )
    .bind(bucket_c)
    .bind(project_id)
    .bind(kind::AWS_S3_BUCKET)
    .bind(provider::AWS)
    .bind(cloud_conn_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue"
               ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                "title", "severity", "status")
           VALUES ($1, 1, $2, $3, 'issue-bucket-c', 'public-read', 'Bucket allows public read', 'Critical', 'Open')"#,
    )
    .bind(issue_c)
    .bind(project_id)
    .bind(bucket_c)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun"
               ("_id", "version", "projectId", "runType", "codeFixTaskType", "status", "userId",
                "triggeredByDataSecurityIssueId")
           VALUES ($1, 1, $2, 'CodeFix', 'FixInfrastructureCode', 'Completed', $3, $4)"#,
    )
    .bind(run_c)
    .bind(project_id)
    .bind(author_id)
    .bind(issue_c)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest"
               ("_id", "version", "projectId", "codeRepositoryId", "aiRunId", "title",
                "pullRequestNumber", "pullRequestUrl", "pullRequestState",
                "repoOrganizationName", "repoName", "mergeCommitSha", "mergedAt",
                "productionCheck", "productionStatus", "productionStatusAt")
           VALUES ($1, 1, $2, $3, $4, 'Block staging public read', 53,
                   'https://github.com/acme/checkout/pull/53', 'merged',
                   'acme', 'checkout', $5, $6, 'StoreConfiguration', 'AwaitingDeploy', $6)"#,
    )
    .bind(pr_c)
    .bind(project_id)
    .bind(repo_id)
    .bind(run_c)
    .bind(FIX_SHA)
    .bind(merged_old)
    .execute(&pool)
    .await?;

    let mail = TestMail::default();
    let service = build_plain_service(&pool);
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(100)),
    )
    .with_mail_service(mail.service(Arc::clone(&service)));
    let mut jobs = DomainExecutorRegistry::ported_only();
    ou_domain_platform::register_executors(&mut jobs, &deps);
    let ds_verifier = Arc::new(LiveDataSecurityFixVerifier::new(pool.clone()));
    let verifier = FixProductionVerifier::new(pool.clone(), service, ch.clone())
        .with_data_security(ds_verifier);

    // Round 1: Fix A posts FixShipped; Fix B sends not-applied emails; Fix C queues ReadConnection!
    let report1 = verifier.verify_all(&|| false).await?;
    assert_eq!((report1.checked, report1.failed), (3, 0), "{report1:?}");

    let status_a: Option<String> = sqlx::query_scalar(
        r#"SELECT "productionStatus" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(pr_a)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status_a.as_deref(), Some("AwaitingDeploy"));

    // Fix C (merged 30h ago, unread since the day mark) requested its day-after read once
    // (`dayReadAskedAt` recorded in baseline; actual `DataSecurity:ReadConnection` queueing is
    // intentionally suppressed by `jobs::queue` while that job is `NotRun` under #14516).
    let baseline_c: Option<Value> = sqlx::query_scalar(
        r#"SELECT "productionBaseline" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(pr_c)
    .fetch_one(&pool)
    .await?;
    assert!(
        baseline_c
            .as_ref()
            .and_then(|v| v.pointer("/storeConfiguration/dayReadAskedAt"))
            .and_then(Value::as_str)
            .is_some(),
        "expected dayReadAskedAt stamped on pr_c: {baseline_c:?}"
    );
    let events_a = issue_feed_events(&pool, issue_a).await?;
    assert!(
        events_a.iter().any(|(kind, _)| kind == "FixShipped"),
        "expected FixShipped on issue_a: {events_a:?}"
    );

    // The owner's address refuses the email: the author has theirs, and the issue does not say yet
    // who was told.
    mail.refuse_address("owner@acme.io");
    assert_eq!(run_owed_notices(&jobs, &pool).await?.len(), 1);
    let subject = "Data Security: pull request #52 merged, but its change was not applied";
    let author = ("author@acme.io".to_string(), subject.to_string());
    assert_eq!(mail.taken(), std::slice::from_ref(&author));
    let not_applied = |events: Vec<(String, String)>| {
        let lines = events
            .into_iter()
            .filter(|(kind, _)| kind == "FixNotApplied");
        lines.map(|(_, line)| line).collect::<Vec<_>>()
    };
    assert!(not_applied(issue_feed_events(&pool, issue_b).await?).is_empty());

    // The next run tells the owner, and nobody twice.
    mail.take_every_address();
    assert!(run_owed_notices(&jobs, &pool).await?.is_empty());
    let owner = ("owner@acme.io".to_string(), subject.to_string());
    assert_eq!(mail.taken(), [author, owner]);
    let bodies = mail.bodies();
    assert!(
        bodies.iter().all(|body| body.contains("analytics-exports")),
        "expected store name in email HTML: {bodies:?}"
    );
    let lines = not_applied(issue_feed_events(&pool, issue_b).await?);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("2 people were emailed"), "{lines:?}");
    let store_events_b = store_feed_events(&pool, bucket_b).await?;
    assert!(
        store_events_b
            .iter()
            .any(|(kind, _)| kind == "IssueFixNotApplied"),
        "expected IssueFixNotApplied on bucket_b: {store_events_b:?}"
    );

    // Now simulate the cloud read resolving issue_a via CheckPassed after merge!
    sqlx::query(
        r#"UPDATE "DataSecurityIssue"
           SET "status" = 'Resolved', "resolution" = 'CheckPassed', "resolvedAt" = $2
           WHERE "_id" = $1"#,
    )
    .bind(issue_a)
    .bind(merged_recent + Duration::minutes(45))
    .execute(&pool)
    .await?;

    // Round 2: Fix A upgrades to FixedInInfrastructureCode + Verified; Fix B does NOT email again!
    let report2 = verifier.verify_all(&|| false).await?;
    assert_eq!((report2.checked, report2.failed), (3, 0), "{report2:?}");

    let status_a2: Option<String> = sqlx::query_scalar(
        r#"SELECT "productionStatus" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(pr_a)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status_a2.as_deref(), Some("Verified"));

    let issue_a_row = sqlx::query(
        r#"SELECT "status", "resolution", "resolutionDetails"
           FROM "DataSecurityIssue" WHERE "_id" = $1"#,
    )
    .bind(issue_a)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        issue_a_row
            .try_get::<Option<String>, _>("resolution")?
            .as_deref(),
        Some("FixedInInfrastructureCode")
    );
    let details_a: Value = issue_a_row
        .try_get::<Option<Value>, _>("resolutionDetails")?
        .unwrap_or(Value::Null);
    assert_eq!(details_a["fix"]["number"], json!(51));

    assert!(run_owed_notices(&jobs, &pool).await?.is_empty());
    assert_eq!(
        mail.taken().len(),
        2,
        "expected no duplicate not-applied email on round 2"
    );

    // A change that was applied by the time somebody could be told is told to nobody.
    sqlx::query(
        r#"UPDATE "DataSecurityIssue"
           SET "status" = 'Resolved', "resolution" = 'CheckPassed', "resolvedAt" = $2
           WHERE "_id" = $1"#,
    )
    .bind(issue_b)
    .bind(now)
    .execute(&pool)
    .await?;
    let late = FixNotApplied {
        project_id,
        fix: ResolutionFix {
            pull_request_id: pr_b.to_string(),
            task_id: None,
            number: Some(52),
            url: None,
            repository: None,
            merged_at: None,
            version: None,
            commit_sha: None,
            deployed_at: None,
        },
        merged_at: merged_old,
        issues: vec![NotAppliedIssue {
            issue_id: issue_b,
            data_store_id: bucket_b,
            check_id: "public-read".to_string(),
        }],
        author_user_id: Some(author_id),
    };
    late.owed("fix-not-applied:late").write_down(&pool).await?;
    assert!(run_owed_notices(&jobs, &pool).await?.is_empty());
    assert_eq!(mail.taken().len(), 2);
    let lines = not_applied(issue_feed_events(&pool, issue_b).await?);
    assert_eq!(lines.len(), 1, "{lines:?}");
    Ok(())
}

#[tokio::test]
async fn data_security_linked_pull_request_hook_and_follower_follow_merge_close_and_verify(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let (project_id, service_id, repo_id) = insert_project_and_repo(&pool).await?;
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Sec', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("sec-{team_id}"))
    .execute(&pool)
    .await?;
    let ada_id = insert_member(&pool, project_id, team_id, "ada@acme.io", "Ada").await?;

    let hosts = Arc::new(FakeHosts::default());
    let realtime = Arc::new(RecordingRealtime::default());
    let relay = DataSecurityLinkedFixStarterRelay::new();

    let mut hooks = PgHookRegistry::new();
    let hook_deps = SecurityDataHookDeps::new(Some(pool.clone()), None)
        .with_dashboard_url(dashboard_url())
        .with_linked_pull_requests(Arc::clone(&hosts) as Arc<dyn LinkedPullRequestStates>)
        .with_data_security_linked_fixes(Arc::new(relay.clone()));
    register_model_hooks(&mut hooks, &hook_deps)?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let ds_verifier = Arc::new(
        LiveDataSecurityFixVerifier::new(pool.clone())
            .with_realtime(Arc::clone(&realtime) as Arc<dyn RealtimeEventEmitter>),
    );
    let fix_verifier = Arc::new(
        FixProductionVerifier::new(pool.clone(), Arc::clone(&service), ch.clone())
            .with_data_security(ds_verifier),
    );
    let linked_fixes = Arc::new(
        DataSecurityLinkedFixes::new(pool.clone(), Arc::clone(&service), fix_verifier)
            .with_reader(Arc::clone(&hosts) as Arc<dyn LinkedPullRequestStates>)
            .with_realtime(Arc::clone(&realtime) as Arc<dyn RealtimeEventEmitter>),
    );
    relay.fill(Arc::clone(&linked_fixes) as Arc<dyn DataSecurityLinkedFixStarter>);

    let follower = SecurityCasePullRequestFollower::new(
        pool.clone(),
        Arc::clone(&hosts) as Arc<dyn LinkedPullRequestStates>,
    )
    .with_service(Arc::clone(&service))
    .with_realtime(Arc::clone(&realtime) as Arc<dyn RealtimeEventEmitter>)
    .with_data_security_linked_fixes(Arc::clone(&linked_fixes));

    let mut props = InteractionProps::for_user(ada_id.to_string(), Some(project_id.to_string()));
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project_id.to_string()],
        global_permissions: vec!["ProjectAdmin".to_string()],
    });
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectAdmin")],
            is_sso_sign_in_awaited: false,
        },
    );

    let now = Utc::now();
    let table = find_table("DataSecurityIssuePullRequest")
        .ok_or("missing DataSecurityIssuePullRequest table")?;

    // ------------------------------------------------------------------
    // Case 1: Already-merged StoreConfiguration PR whose issue already passed its check
    // -> hook stamps AwaitingDeploy, posts full FixLinked line, start_following verifies immediately!
    // ------------------------------------------------------------------
    let bucket_id = Uuid::new_v4();
    let bucket_issue_id = Uuid::new_v4();
    let merged_at = now - Duration::hours(2);
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
           VALUES ($1, 1, $2, 'backups-bucket', 'cloud:aws:s3:backups-bucket', $3)"#,
    )
    .bind(bucket_id)
    .bind(project_id)
    .bind(kind::AWS_S3_BUCKET)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue"
               ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                "title", "severity", "status", "resolution", "resolvedAt")
           VALUES ($1, 1, $2, $3, 'linked-infra', 'public-read', 'Public bucket', 'High',
                   'Resolved', 'CheckPassed', $4)"#,
    )
    .bind(bucket_issue_id)
    .bind(project_id)
    .bind(bucket_id)
    .bind(merged_at + Duration::minutes(30))
    .execute(&pool)
    .await?;
    hosts.answer(
        90,
        Ok(LinkedPullRequestState {
            state: PullRequestState::Merged,
            merge_commit_sha: Some(FIX_SHA.to_string()),
            merged_at: Some(merged_at),
        }),
    );

    let created_merged = service
        .create(
            table,
            Map::from_iter([
                ("projectId".to_string(), json!(project_id.to_string())),
                (
                    "dataSecurityIssueId".to_string(),
                    json!(bucket_issue_id.to_string()),
                ),
                (
                    "pullRequestUrl".to_string(),
                    json!("https://github.com/acme/checkout/pull/90"),
                ),
            ]),
            &props,
            Vec::new(),
        )
        .await?;
    let merged_link_id = Uuid::parse_str(
        created_merged
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing created _id")?,
    )?;

    let link_status: Option<String> = sqlx::query_scalar(
        r#"SELECT "productionStatus" FROM "DataSecurityIssuePullRequest" WHERE "_id" = $1"#,
    )
    .bind(merged_link_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(link_status.as_deref(), Some("Verified"));
    let bucket_resolution: Option<String> =
        sqlx::query_scalar(r#"SELECT "resolution" FROM "DataSecurityIssue" WHERE "_id" = $1"#)
            .bind(bucket_issue_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        bucket_resolution.as_deref(),
        Some("FixedInInfrastructureCode")
    );
    let bucket_events = issue_feed_events(&pool, bucket_issue_id).await?;
    assert!(
        bucket_events.iter().any(|(kind, md)| {
            kind == "FixLinked" && md.contains("fixed in infrastructure code")
        }),
        "expected full StoreConfiguration FixLinked line: {bucket_events:?}"
    );
    let rt1 = realtime.take();
    assert!(
        rt1.iter()
            .any(|e| e.table_name == "DataSecurityIssuePullRequest"
                && e.record_id == merged_link_id.to_string()),
        "expected realtime event on linked fix verification: {rt1:?}"
    );

    // ------------------------------------------------------------------
    // Case 2: Open TelemetryLeak PR -> baseline taken immediately on link;
    // then host merges PR #91 -> SecurityCases:FollowLinkedPullRequests merges & verifies it!
    // ------------------------------------------------------------------
    let log_store_id = Uuid::new_v4();
    let leak_issue_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    let last_seen = now - Duration::hours(30);
    let baseline_hour = truncate_to_hour(last_seen);
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId")
           VALUES ($1, 1, $2, 'checkout logs', $3, $4, $5)"#,
    )
    .bind(log_store_id)
    .bind(project_id)
    .bind(telemetry_store_key(&service_id.to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS)
    .bind(service_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LogScrubRule"
               ("_id", "version", "projectId", "name", "patternType", "scrubAction",
                "fieldsToScrub", "isEnabled", "sortOrder")
           VALUES ($1, 1, $2, 'Scrub email', 'email', 'mask', 'both', true, 1)"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding"
               ("_id", "version", "projectId", "dataStoreId", "findingKey",
                "dataTypeId", "dataTypeName", "location", "confidence", "matchCount",
                "lastSeenAt", "isSuppressed", "isScrubbed")
           VALUES ($1, 1, $2, $3, 'linked-leak-email', 'email-address', 'Email address',
                   'attributes.user.email', 'High', 10, $4, false, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(log_store_id)
    .bind(last_seen)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue"
               ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                "title", "severity", "status")
           VALUES ($1, 1, $2, $3, 'linked-leak-issue', $4, 'Email in logs', 'High', 'Open')"#,
    )
    .bind(leak_issue_id)
    .bind(project_id)
    .bind(log_store_id)
    .bind(SENSITIVE_DATA_IN_TELEMETRY)
    .execute(&pool)
    .await?;
    insert_scrub_value_count(
        &ch,
        project_id,
        rule_id,
        service_id,
        "1.0.0",
        baseline_hour,
        18,
        baseline_hour + Duration::minutes(20),
    )
    .await?;
    let before_times: Vec<DateTime<Utc>> = (0..120)
        .map(|i| baseline_hour + Duration::seconds(i * 20))
        .collect();
    insert_log_rows(
        &ch,
        project_id,
        service_id,
        "1.0.0",
        &before_times,
        "checkout ok",
        &Map::new(),
    )
    .await?;

    hosts.answer(
        91,
        Ok(LinkedPullRequestState {
            state: PullRequestState::Open,
            merge_commit_sha: None,
            merged_at: None,
        }),
    );
    let created_open = service
        .create(
            table,
            Map::from_iter([
                ("projectId".to_string(), json!(project_id.to_string())),
                (
                    "dataSecurityIssueId".to_string(),
                    json!(leak_issue_id.to_string()),
                ),
                (
                    "pullRequestUrl".to_string(),
                    json!("https://github.com/acme/checkout/pull/91"),
                ),
            ]),
            &props,
            Vec::new(),
        )
        .await?;
    let open_link_id = Uuid::parse_str(
        created_open
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing created _id")?,
    )?;
    // Baseline was saved immediately by start_following!
    let saved_baseline: Option<Value> = sqlx::query_scalar(
        r#"SELECT "productionBaseline" FROM "DataSecurityIssuePullRequest" WHERE "_id" = $1"#,
    )
    .bind(open_link_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        saved_baseline
            .as_ref()
            .and_then(|v| v.get("telemetryLeak"))
            .is_some(),
        "expected telemetryLeak baseline saved on create: {saved_baseline:?}"
    );

    // ------------------------------------------------------------------
    // Case 3: Another open PR (#92) closed without merging -> FixClosed line + realtime!
    // ------------------------------------------------------------------
    hosts.answer(
        92,
        Ok(LinkedPullRequestState {
            state: PullRequestState::Open,
            merge_commit_sha: None,
            merged_at: None,
        }),
    );
    let created_to_close = service
        .create(
            table,
            Map::from_iter([
                ("projectId".to_string(), json!(project_id.to_string())),
                (
                    "dataSecurityIssueId".to_string(),
                    json!(bucket_issue_id.to_string()),
                ),
                (
                    "pullRequestUrl".to_string(),
                    json!("https://github.com/acme/checkout/pull/92"),
                ),
            ]),
            &props,
            Vec::new(),
        )
        .await?;
    let close_link_id = Uuid::parse_str(
        created_to_close
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing created _id")?,
    )?;

    // ------------------------------------------------------------------
    // Case 4: Telemetry leak issue with NO finding -> start_following marks Unverifiable + FixUnverifiable!
    // ------------------------------------------------------------------
    let empty_store_id = Uuid::new_v4();
    let empty_issue_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId")
           VALUES ($1, 1, $2, 'empty logs', $3, $4, $5)"#,
    )
    .bind(empty_store_id)
    .bind(project_id)
    .bind(telemetry_store_key(&Uuid::new_v4().to_string(), kind::TELEMETRY_LOGS))
    .bind(kind::TELEMETRY_LOGS)
    .bind(service_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue"
               ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                "title", "severity", "status")
           VALUES ($1, 1, $2, $3, 'empty-leak-issue', $4, 'Empty leak', 'Medium', 'Open')"#,
    )
    .bind(empty_issue_id)
    .bind(project_id)
    .bind(empty_store_id)
    .bind(SENSITIVE_DATA_IN_TELEMETRY)
    .execute(&pool)
    .await?;
    hosts.answer(
        93,
        Ok(LinkedPullRequestState {
            state: PullRequestState::Open,
            merge_commit_sha: None,
            merged_at: None,
        }),
    );
    let created_unverifiable = service
        .create(
            table,
            Map::from_iter([
                ("projectId".to_string(), json!(project_id.to_string())),
                (
                    "dataSecurityIssueId".to_string(),
                    json!(empty_issue_id.to_string()),
                ),
                (
                    "pullRequestUrl".to_string(),
                    json!("https://github.com/acme/checkout/pull/93"),
                ),
            ]),
            &props,
            Vec::new(),
        )
        .await?;
    let unverifiable_link_id = Uuid::parse_str(
        created_unverifiable
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing created _id")?,
    )?;
    let unv_status: Option<String> = sqlx::query_scalar(
        r#"SELECT "productionStatus" FROM "DataSecurityIssuePullRequest" WHERE "_id" = $1"#,
    )
    .bind(unverifiable_link_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(unv_status.as_deref(), Some("Unverifiable"));
    let unv_events = issue_feed_events(&pool, empty_issue_id).await?;
    assert!(
        unv_events
            .iter()
            .any(|(kind, md)| kind == "FixUnverifiable" && md.contains("cannot tell")),
        "expected FixUnverifiable line on empty leak issue: {unv_events:?}"
    );

    // Now flip PR #91 -> Merged (28h ago, deploy 27h ago with clean 2.0.0 traffic) and PR #92 -> Closed!
    let pr91_merged = now - Duration::hours(28);
    let pr91_deployed = pr91_merged + Duration::hours(1);
    hosts.answer(
        91,
        Ok(LinkedPullRequestState {
            state: PullRequestState::Merged,
            merge_commit_sha: Some(FIX_SHA.to_string()),
            merged_at: Some(pr91_merged),
        }),
    );
    hosts.answer(
        92,
        Ok(LinkedPullRequestState {
            state: PullRequestState::Closed,
            merge_commit_sha: None,
            merged_at: None,
        }),
    );
    insert_deploy(&ch, project_id, service_id, pr91_deployed, FIX_SHA, "2.0.0").await?;
    let clean_after: Vec<DateTime<Utc>> = (0..120)
        .map(|i| pr91_deployed + Duration::hours(2) + Duration::seconds(i * 30))
        .collect();
    insert_log_rows(
        &ch,
        project_id,
        service_id,
        "2.0.0",
        &clean_after,
        "checkout ok",
        &Map::new(),
    )
    .await?;
    let _ = realtime.take();

    // Run SecurityCases:FollowLinkedPullRequests!
    let spec = find_job_spec(FOLLOW_LINKED_PULL_REQUESTS_JOB, false)
        .ok_or("missing SecurityCases:FollowLinkedPullRequests job spec")?;
    let ctx = WorkerJobContext::new(
        FOLLOW_LINKED_PULL_REQUESTS_JOB,
        spec.queue,
        json!({}),
        JobDeadline::none(),
    );
    let result = follower.execute(spec, &ctx).await?;
    assert!(
        result
            .summary
            .contains("Data Security issues: 1 merged, 1 closed without merging"),
        "unexpected follower summary: {}",
        result.summary
    );

    // PR #91: merged AND immediately verified! Issue resolved as FixedInCode!
    let pr91_row = sqlx::query(
        r#"SELECT "pullRequestState", "productionStatus", "deployedVersion"
           FROM "DataSecurityIssuePullRequest" WHERE "_id" = $1"#,
    )
    .bind(open_link_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        pr91_row
            .try_get::<Option<String>, _>("pullRequestState")?
            .as_deref(),
        Some("merged")
    );
    assert_eq!(
        pr91_row
            .try_get::<Option<String>, _>("productionStatus")?
            .as_deref(),
        Some("Verified")
    );
    assert_eq!(
        pr91_row
            .try_get::<Option<String>, _>("deployedVersion")?
            .as_deref(),
        Some("2.0.0")
    );
    let leak_issue_row =
        sqlx::query(r#"SELECT "status", "resolution" FROM "DataSecurityIssue" WHERE "_id" = $1"#)
            .bind(leak_issue_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        leak_issue_row
            .try_get::<Option<String>, _>("status")?
            .as_deref(),
        Some("Resolved")
    );
    assert_eq!(
        leak_issue_row
            .try_get::<Option<String>, _>("resolution")?
            .as_deref(),
        Some("FixedInCode")
    );

    // PR #92: closed without merging -> FixClosed line posted on issue!
    let pr92_state: Option<String> = sqlx::query_scalar(
        r#"SELECT "pullRequestState" FROM "DataSecurityIssuePullRequest" WHERE "_id" = $1"#,
    )
    .bind(close_link_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pr92_state.as_deref(), Some("closed"));
    let closed_events = issue_feed_events(&pool, bucket_issue_id).await?;
    assert!(
        closed_events
            .iter()
            .any(|(kind, md)| { kind == "FixClosed" && md.contains("closed without merging") }),
        "expected FixClosed line on issue: {closed_events:?}"
    );

    // Both linked fix updates announced on realtime!
    let rt2 = realtime.take();
    assert!(
        rt2.iter().any(|e| e.record_id == open_link_id.to_string()),
        "expected realtime update for PR #91: {rt2:?}"
    );
    assert!(
        rt2.iter().any(|e| e.record_id == close_link_id.to_string()),
        "expected realtime update for PR #92: {rt2:?}"
    );
    let _ = repo_id;
    Ok(())
}

/// The "merged, not applied" email goes only to current project members who can read its data
/// stores (and only about the stores they can read), while store owners are told as for new
/// issues and timelines are written even when nobody is emailed (#20944).
#[tokio::test]
async fn fix_not_applied_emails_only_members_who_can_read_the_stores() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let (project_id, _service_id, _repo_id) = insert_project_and_repo(&pool).await?;
    let cloud_conn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "isEnabled")
           VALUES ($1, 1, $2, 'AWS Prod', 'aws', '{}', true)"#,
    )
    .bind(cloud_conn_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let [label_a, label_b] = [Uuid::new_v4(), Uuid::new_v4()];
    for (id, name) in [(label_a, "team-a"), (label_b, "team-b")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ($1, 1, $2, $3, $4, '#000000')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{name}-{id}"))
        .execute(&pool)
        .await?;
    }

    let [team_all, team_a_only, team_no_read, team_left] = [(); 4].map(|()| Uuid::new_v4());
    for (id, name) in [
        (team_all, "AllStores"),
        (team_a_only, "TeamAOnly"),
        (team_no_read, "NoRead"),
        (team_left, "LeftTeam"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{name}-{id}"))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "scope", "isBlockPermission")
           VALUES ($1, 1, $2, $3, 'ReadDataStore', 'All', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_all)
    .execute(&pool)
    .await?;
    let perm_a = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "scope", "isBlockPermission")
           VALUES ($1, 1, $2, $3, 'ReadDataStore', 'All', false)"#,
    )
    .bind(perm_a)
    .bind(project_id)
    .bind(team_a_only)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(perm_a)
    .bind(label_a)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "scope", "isBlockPermission")
           VALUES ($1, 1, $2, $3, 'ReadDataStore', 'All', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_left)
    .execute(&pool)
    .await?;

    let owner_id = insert_member(&pool, project_id, team_all, "owner@acme.io", "Owner").await?;
    let reader_all = insert_member(&pool, project_id, team_all, "all@acme.io", "All").await?;
    let reader_a = insert_member(&pool, project_id, team_a_only, "only-a@acme.io", "OnlyA").await?;
    let no_read =
        insert_member(&pool, project_id, team_no_read, "noread@acme.io", "NoRead").await?;
    let departed = insert_member(&pool, project_id, team_left, "left@acme.io", "Left").await?;
    sqlx::query(r#"UPDATE "TeamMember" SET "deletedAt" = NOW() WHERE "userId" = $1"#)
        .bind(departed)
        .execute(&pool)
        .await?;

    let now = Utc::now();
    let merged_at = now - Duration::hours(30);
    let [store_a, store_b, issue_a, issue_b] = [(); 4].map(|()| Uuid::new_v4());
    for (store_id, name, label, issue_id, key) in [
        (store_a, "orders-a", label_a, issue_a, "issue-a"),
        (store_b, "billing-b", label_b, issue_b, "issue-b"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore"
                   ("_id", "version", "projectId", "name", "storeKey", "kind", "provider",
                    "cloudConnectionId", "cloudAccountNumber", "configurationReadAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, '123456789012', $8)"#,
        )
        .bind(store_id)
        .bind(project_id)
        .bind(name)
        .bind(format!("cloud:aws:s3:{name}"))
        .bind(kind::AWS_S3_BUCKET)
        .bind(provider::AWS)
        .bind(cloud_conn_id)
        .bind(merged_at + Duration::hours(26))
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ($1, $2)"#)
            .bind(store_id)
            .bind(label)
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "DataSecurityIssue"
                   ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId",
                    "title", "severity", "status")
               VALUES ($1, 1, $2, $3, $4, 'public-read', 'Bucket allows public read', 'Critical', 'Open')"#,
        )
        .bind(issue_id)
        .bind(project_id)
        .bind(store_id)
        .bind(key)
        .execute(&pool)
        .await?;
    }

    let mail = TestMail::default();
    let service = build_plain_service(&pool);
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(100)),
    )
    .with_mail_service(mail.service(Arc::clone(&service)));
    let mut jobs = DomainExecutorRegistry::ported_only();
    ou_domain_platform::register_executors(&mut jobs, &deps);

    let both_issues = vec![
        NotAppliedIssue {
            issue_id: issue_a,
            data_store_id: store_a,
            check_id: "public-read".to_string(),
        },
        NotAppliedIssue {
            issue_id: issue_b,
            data_store_id: store_b,
            check_id: "public-read".to_string(),
        },
    ];
    let make_notice = |number: u64, author_user_id: Option<Uuid>| FixNotApplied {
        project_id,
        fix: ResolutionFix {
            pull_request_id: Uuid::new_v4().to_string(),
            task_id: None,
            number: Some(number),
            url: None,
            repository: None,
            merged_at: None,
            version: None,
            commit_sha: None,
            deployed_at: None,
        },
        merged_at,
        issues: both_issues.clone(),
        author_user_id,
    };

    // 1. Author who left the project: no email, timelines still written.
    make_notice(61, Some(departed))
        .owed("fix-not-applied:departed")
        .write_down(&pool)
        .await?;
    assert!(run_owed_notices(&jobs, &pool).await?.is_empty());
    assert!(mail.taken().is_empty(), "{:?}", mail.taken());
    assert!(issue_feed_events(&pool, issue_a)
        .await?
        .iter()
        .any(|(kind, _)| kind == "FixNotApplied"));
    assert!(store_feed_events(&pool, store_a)
        .await?
        .iter()
        .any(|(kind, _)| kind == "IssueFixNotApplied"));

    // 2. Member who cannot read data stores: no email.
    make_notice(62, Some(no_read))
        .owed("fix-not-applied:noread")
        .write_down(&pool)
        .await?;
    assert!(run_owed_notices(&jobs, &pool).await?.is_empty());
    assert!(mail.taken().is_empty(), "{:?}", mail.taken());

    // 3. Member scoped to label_a: emailed once, mentioning orders-a and not billing-b.
    make_notice(63, Some(reader_a))
        .owed("fix-not-applied:only-a")
        .write_down(&pool)
        .await?;
    assert!(run_owed_notices(&jobs, &pool).await?.is_empty());
    assert_eq!(mail.taken().len(), 1, "{:?}", mail.taken());
    assert_eq!(mail.taken()[0].0, "only-a@acme.io");
    let scoped_body = mail.bodies().pop().ok_or("missing email body")?;
    assert!(scoped_body.contains("orders-a"), "{scoped_body}");
    assert!(!scoped_body.contains("billing-b"), "{scoped_body}");

    // 4. Store owner + member author who can read both stores: each emailed once.
    sqlx::query(
        r#"INSERT INTO "DataStoreOwnerUser" ("version", "projectId", "userId", "dataStoreId", "isOwnerNotified")
           VALUES (1, $1, $2, $3, true)"#,
    )
    .bind(project_id)
    .bind(owner_id)
    .bind(store_b)
    .execute(&pool)
    .await?;
    make_notice(64, Some(reader_all))
        .owed("fix-not-applied:owner-and-reader")
        .write_down(&pool)
        .await?;
    assert!(run_owed_notices(&jobs, &pool).await?.is_empty());
    let mut recipients: Vec<String> = mail.taken().into_iter().skip(1).map(|(to, _)| to).collect();
    recipients.sort();
    assert_eq!(recipients, ["all@acme.io", "owner@acme.io"]);
    Ok(())
}
