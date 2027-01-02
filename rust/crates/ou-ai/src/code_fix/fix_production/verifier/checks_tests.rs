//! Behavioral unit and live PG/ClickHouse tests for `verifier/{checks, llm_quality_fix, rum_ux_fix, metric_fix}.rs`.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::llm_quality_fix::{
    build_bad_answer_window_statement, build_cost_regression_window_statement,
    build_tool_loop_conversations_statement, build_tool_loop_turns_statement,
    LlmQualityFixBaseline,
};
use super::metric_fix::MetricHealthFixBaseline;
use super::rum_ux_fix::{
    frustration_measure_statement, inferred_funnel_measure_statement, web_vitals_measure_statement,
    RumUxFixBaseline,
};
use super::*;
use crate::code_fix::fix_production::llm_quality_verdict::LlmQualityFixKind;
use crate::code_fix::fix_production::metric_verdict::MetricHealthFixKind;
use crate::code_fix::fix_production::rum_ux_verdict::RumUxFixKind;
use crate::insight_scan::rum_web_vitals::CoreWebVital;
use crate::insight_scan::{LLM_BAD_ANSWER_SPIKE, LLM_COST_REGRESSION, LLM_TOOL_LOOP};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CH_TABLES: [&str; 8] = [
    "ChangeEventV1",
    "ExceptionItemV3",
    "SpanItemV3",
    "LogItemV3",
    "SloHistory",
    "MetricItemV3",
    "RumSessionV1",
    "RumProductAnalyticsEventV1",
];

fn precise(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

fn to_sec(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

fn on_the_hour(base: DateTime<Utc>, add_hours: i64) -> DateTime<Utc> {
    base + Duration::hours(add_hours)
        + Duration::minutes(FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes + 1)
}

struct TestEnv {
    _db: ou_testkit::TestPgDatabase,
    _ch: ou_testkit::TestClickHouseDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    clickhouse: ClickHouseClient,
    project_id: Uuid,
    service_id: Uuid,
    repository_id: Uuid,
}

impl TestEnv {
    async fn new() -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let Some((ch, clickhouse)) = ou_db_ch::testing::fresh_clickhouse_tables(&CH_TABLES).await?
        else {
            return Ok(None);
        };
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Acme', $2)"#,
        )
        .bind(project_id)
        .bind(format!("acme-{project_id}"))
        .execute(&pool)
        .await?;

        let service_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'checkout', $3)"#,
        )
        .bind(service_id)
        .bind(project_id)
        .bind(format!("checkout-{service_id}"))
        .execute(&pool)
        .await?;

        let repository_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
                   "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
               VALUES ($1, 1, $2, 'api', $3, 'GitHub', 'acme', 'api', 'main')"#,
        )
        .bind(repository_id)
        .bind(project_id)
        .bind(format!("api-{repository_id}"))
        .execute(&pool)
        .await?;

        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: "verifier-checks-test".to_string(),
                ..PgServiceConfig::default()
            },
        ));
        Ok(Some(Self {
            _db: db,
            _ch: ch,
            pool,
            service,
            clickhouse,
            project_id,
            service_id,
            repository_id,
        }))
    }

    fn verifier(&self) -> FixProductionVerifier {
        FixProductionVerifier::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            self.clickhouse.clone(),
        )
    }

    async fn insert_run(
        &self,
        project_id: Uuid,
        code_task_id: Option<Uuid>,
        task_type: &str,
        insight_id: Option<Uuid>,
        exception_id: Option<Uuid>,
        task_context: Option<Value>,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
                   "codeTaskId", "codeFixTaskType", "triggeredByAiInsightId",
                   "triggeredByTelemetryExceptionId", "taskContext")
               VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3, $4, $5, $6, $7)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(code_task_id)
        .bind(task_type)
        .bind(insight_id)
        .bind(exception_id)
        .bind(task_context)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn insert_insight(
        &self,
        insight_type: &str,
        service_id: Option<Uuid>,
        service_name: Option<&str>,
        metric_name: Option<&str>,
        evidence: Option<Value>,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status",
                   "severity", "fingerprint", "title", "detailMarkdown", "firstSeenAt", "lastSeenAt",
                   "telemetryServiceId", "serviceName", "metricName", "evidence")
               VALUES ($1, 1, $2, $3, 'FixOpened', 'High', $4, 'Test insight', 'Detail',
                   NOW() - INTERVAL '5 days', NOW(), $5, $6, $7, $8)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(insight_type)
        .bind(format!("fp-{id}"))
        .bind(service_id)
        .bind(service_name)
        .bind(metric_name)
        .bind(evidence)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_fix(
        &self,
        ai_run_id: Option<Uuid>,
        check: &str,
        merge_sha: &str,
        merged_at: DateTime<Utc>,
        deployed_at: Option<DateTime<Utc>>,
        deployed_version: Option<&str>,
        baseline: Map<String, Value>,
    ) -> Result<FollowedFix, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        let status = if deployed_at.is_some() {
            "Watching"
        } else {
            "AwaitingDeploy"
        };
        sqlx::query(
            r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
                   "title", "pullRequestUrl", "pullRequestNumber", "pullRequestState", "aiRunId",
                   "repoOrganizationName", "repoName", "mergeCommitSha", "mergedAt",
                   "deployedAt", "deployedVersion", "deployedCommitSha",
                   "productionCheck", "productionStatus", "productionStatusAt",
                   "productionSummary", "productionBaseline")
               VALUES ($1, 1, $2, $3, 'Fix PR', 'https://github.com/acme/api/pull/99', 99,
                   'merged', $4, 'acme', 'api', $5, $6, $7, $8, $9, $10, $11, $6, 'Watching', $12)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(self.repository_id)
        .bind(ai_run_id)
        .bind(merge_sha)
        .bind(merged_at)
        .bind(deployed_at)
        .bind(deployed_version)
        .bind(deployed_at.map(|_| merge_sha))
        .bind(check)
        .bind(status)
        .bind(Value::Object(baseline.clone()))
        .execute(&self.pool)
        .await?;

        Ok(FollowedFix {
            id,
            project_id: self.project_id,
            ai_run_id,
            data_security_issue_id: None,
            created_by_user_id: None,
            code_repository_id: Some(self.repository_id),
            created_at: Some(merged_at),
            merge_commit_sha: Some(merge_sha.to_string()),
            merged_at: Some(merged_at),
            production_status: Some(status.to_string()),
            production_status_at: Some(merged_at),
            production_summary: Some("Watching".to_string()),
            production_check: Some(check.to_string()),
            production_baseline: baseline,
            pull_request_number: Some(99),
            pull_request_url: Some("https://github.com/acme/api/pull/99".to_string()),
            deployed_at,
            deployed_version: deployed_version.map(str::to_string),
            deployed_commit_sha: deployed_at.map(|_| merge_sha.to_string()),
            repo_organization_name: Some("acme".to_string()),
            repo_name: Some("api".to_string()),
            repository: None,
            linked_fix_shown_written: false,
        })
    }

    async fn read_fix_status(
        &self,
        id: Uuid,
    ) -> Result<(Option<String>, Option<String>), Box<dyn std::error::Error>> {
        let row = sqlx::query(
            r#"SELECT "productionStatus", "productionSummary"
               FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok((
            row.try_get("productionStatus")?,
            row.try_get("productionSummary")?,
        ))
    }

    async fn read_insight_status(&self, id: Uuid) -> Result<String, Box<dyn std::error::Error>> {
        Ok(
            sqlx::query_scalar(r#"SELECT "status" FROM "AIInsight" WHERE "_id" = $1"#)
                .bind(id)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    async fn insert_deploy(
        &self,
        at: DateTime<Utc>,
        service_id: Option<Uuid>,
        sha: &str,
        version: Option<&str>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut attrs = Map::new();
        attrs.insert("commitSha".to_string(), json!(sha));
        if let Some(v) = version {
            attrs.insert("version".to_string(), json!(v));
        }
        let row = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": self.project_id.to_string(),
            "primaryEntityId": service_id.map(|id| id.to_string()),
            "primaryEntityType": service_id.map(|_| "OpenTelemetry"),
            "time": precise(at),
            "eventType": "deployment",
            "title": "Deploy",
            "attributes": Value::Object(attrs),
            "retentionDate": to_sec(at + Duration::days(30)),
            "createdAt": to_sec(at),
        });
        self.clickhouse
            .insert_json_each_row_bytes("ChangeEventV1Local", format!("{row}\n").as_bytes())
            .await?;
        Ok(())
    }

    async fn insert_spans(
        &self,
        name: &str,
        start: DateTime<Utc>,
        count: i64,
        errors: i64,
        duration_ms: i64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let lines: String = (0..count)
            .map(|i| {
                let t = start + Duration::seconds(i);
                let ns = t.timestamp_nanos_opt().unwrap_or_default();
                format!(
                    "{}\n",
                    json!({
                        "_id": Uuid::new_v4().to_string(),
                        "projectId": self.project_id.to_string(),
                        "primaryEntityId": self.service_id.to_string(),
                        "primaryEntityType": "OpenTelemetry",
                        "startTime": precise(t),
                        "endTime": precise(t + Duration::milliseconds(duration_ms)),
                        "startTimeUnixNano": ns,
                        "endTimeUnixNano": ns + duration_ms * 1_000_000,
                        "durationUnixNano": duration_ms * 1_000_000,
                        "traceId": Uuid::new_v4().simple().to_string(),
                        "spanId": format!("{i:016x}"),
                        "statusCode": if i < errors { 2 } else { 1 },
                        "name": name,
                        "kind": "SPAN_KIND_SERVER",
                        "isRootSpan": true,
                        "attributes": {},
                        "attributeKeys": [],
                        "retentionDate": to_sec(t + Duration::days(30)),
                        "createdAt": to_sec(t),
                    })
                )
            })
            .collect();
        self.clickhouse
            .insert_json_each_row_bytes("SpanItemV3Local", lines.as_bytes())
            .await?;
        Ok(())
    }

    async fn insert_exceptions(
        &self,
        start: DateTime<Utc>,
        total: i64,
        with_stack: i64,
        release: Option<&str>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let lines: String = (0..total)
            .map(|i| {
                let t = start + Duration::seconds(i);
                format!(
                    "{}\n",
                    json!({
                        "_id": Uuid::new_v4().to_string(),
                        "projectId": self.project_id.to_string(),
                        "primaryEntityId": self.service_id.to_string(),
                        "primaryEntityType": "OpenTelemetry",
                        "time": precise(t),
                        "timeUnixNano": t.timestamp_nanos_opt().unwrap_or_default(),
                        "exceptionType": "TypeError",
                        "fingerprint": "fp-existing-stack-trace",
                        "stackTrace": if i < with_stack { "at pay (src/pay.ts:42:3)" } else { "" },
                        "release": release.unwrap_or(""),
                        "duplicateOf": "",
                        "retentionDate": to_sec(t + Duration::days(30)),
                        "createdAt": to_sec(t),
                    })
                )
            })
            .collect();
        self.clickhouse
            .insert_json_each_row_bytes("ExceptionItemV3Local", lines.as_bytes())
            .await?;
        Ok(())
    }
}

#[tokio::test]
async fn checks_covers_read_run_external_guardrail_operation_failure_and_missing_stack_trace(
) -> TestResult {
    let Some(env) = TestEnv::new().await? else {
        return Ok(());
    };
    let verifier = env.verifier();
    let now = Utc::now();
    let sha = "abcdef1234567890abcdef1234567890abcdef12";

    // 1. read_run: cross-project ignored, reply turn inherits first turn's insight_id.
    let other_project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Other', $2)"#,
    )
    .bind(other_project)
    .bind(format!("other-{other_project}"))
    .execute(&env.pool)
    .await?;
    let cross_run = env
        .insert_run(other_project, None, "FixException", None, None, None)
        .await?;
    let mut fix_cross = env
        .insert_fix(
            Some(cross_run),
            "Exception",
            sha,
            now,
            None,
            None,
            Map::new(),
        )
        .await?;
    assert!(verifier.read_run(&fix_cross).await?.is_none());
    assert!(verifier
        .read_exception(&fix_cross, None, None)
        .await?
        .is_none());

    let insight_id = env
        .insert_insight("TraceFailingOperation", None, None, None, None)
        .await?;
    let first_turn = env
        .insert_run(
            env.project_id,
            None,
            "CodeRequest",
            Some(insight_id),
            None,
            None,
        )
        .await?;
    let reply_turn = env
        .insert_run(
            env.project_id,
            Some(first_turn),
            "CodeRequest",
            None,
            None,
            None,
        )
        .await?;
    fix_cross.ai_run_id = Some(reply_turn);
    let read = verifier.read_run(&fix_cross).await?;
    assert_eq!(read.and_then(|r| r.insight_id), Some(insight_id));

    // 2. verify_exception_fix: external watch with fingerprint & NULL exception primaryEntityId, and missing exception -> Unverifiable.
    let mut missing_exc_fix = env
        .insert_fix(None, "Exception", sha, now, None, None, Map::new())
        .await?;
    let mut vrun = VerifierRun::new(now);
    verifier
        .verify_exception_fix(&mut missing_exc_fix, &mut vrun)
        .await?;
    let (st, summary) = env.read_fix_status(missing_exc_fix.id).await?;
    assert_eq!(st.as_deref(), Some("Unverifiable"));
    assert!(summary
        .as_deref()
        .is_some_and(|s| s.contains("no longer exists")));

    let exc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
               "message", "exceptionType", "fingerprint", "occuranceCount", "firstSeenAt",
               "lastSeenAt", "isResolved", "markedAsResolvedAt")
           VALUES ($1, 1, $2, $3, 'boom', 'RangeError', 'ext-fp-1', 10, NOW() - INTERVAL '5 days', NOW(), TRUE, NOW())"#,
    )
    .bind(exc_id)
    .bind(env.project_id)
    .bind(env.service_id)
    .execute(&env.pool)
    .await?;
    let mut ext_exc_baseline = Map::new();
    ext_exc_baseline.insert(
        "externalWatch".to_string(),
        json!({
            "targetExceptionFingerprint": "ext-fp-1",
            "targetServiceId": env.service_id.to_string(),
        }),
    );
    let merged_at = now - Duration::days(3);
    let deployed_at = now - Duration::days(2);
    let mut ext_exc_fix = env
        .insert_fix(
            None,
            "Exception",
            sha,
            merged_at,
            Some(deployed_at),
            Some("v1.0.0"),
            ext_exc_baseline,
        )
        .await?;
    verifier
        .verify_exception_fix(&mut ext_exc_fix, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_fix_status(ext_exc_fix.id).await?.0.as_deref(),
        Some("Watching")
    );

    // 3. verify_external_deploy_guardrail: no scope -> Unverifiable, early watching, early regression probe, full watch -> Verified.
    let mut no_scope_fix = env
        .insert_fix(None, "Telemetry", sha, merged_at, None, None, Map::new())
        .await?;
    verifier
        .verify_external_deploy_guardrail(
            &mut no_scope_fix,
            &mut VerifierRun::new(now),
            ExternalWatch::default(),
        )
        .await?;
    assert_eq!(
        env.read_fix_status(no_scope_fix.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    let guardrail_ext = ExternalWatch {
        mode: Some("DeployGuardrail".to_string()),
        target_service_id: Some(env.service_id.to_string()),
        guardrail_watch_hours: Some(4.0),
        ..Default::default()
    };
    let mut early_guard = env
        .insert_fix(
            None,
            "Telemetry",
            sha,
            now - Duration::hours(1),
            Some(now - Duration::minutes(12)),
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_external_deploy_guardrail(
            &mut early_guard,
            &mut VerifierRun::new(now),
            guardrail_ext.clone(),
        )
        .await?;
    assert_eq!(
        env.read_fix_status(early_guard.id).await?.0.as_deref(),
        Some("Watching")
    );

    let mut mid_guard = env
        .insert_fix(
            None,
            "Telemetry",
            sha,
            now - Duration::hours(3),
            Some(now - Duration::hours(2)),
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_external_deploy_guardrail(
            &mut mid_guard,
            &mut VerifierRun::new(now),
            guardrail_ext.clone(),
        )
        .await?;
    assert_eq!(
        env.read_fix_status(mid_guard.id).await?.0.as_deref(),
        Some("Watching")
    );

    let mut complete_guard = env
        .insert_fix(
            None,
            "Telemetry",
            sha,
            now - Duration::hours(7),
            Some(now - Duration::hours(6)),
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_external_deploy_guardrail(
            &mut complete_guard,
            &mut VerifierRun::new(now),
            guardrail_ext,
        )
        .await?;
    assert_eq!(
        env.read_fix_status(complete_guard.id).await?.0.as_deref(),
        Some("Verified")
    );

    // 4. verify_operation_failure_fix: missing target -> Unverifiable, full baseline + watching + not-due + Verified & Regressed.
    let mut op_missing_fix = env
        .insert_fix(None, "Exception", sha, merged_at, None, None, Map::new())
        .await?;
    verifier
        .verify_operation_failure_fix(&mut op_missing_fix, &mut VerifierRun::new(now), None)
        .await?;
    assert_eq!(
        env.read_fix_status(op_missing_fix.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    let op_insight = env
        .insert_insight(
            "TraceFailingOperation",
            None,
            Some("checkout"),
            None,
            Some(json!({
                "trace": {
                    "serviceId": env.service_id.to_string(),
                    "operationName": "POST /pay"
                }
            })),
        )
        .await?;
    // Seed pre-merge failing spans (120 spans, 60 failed = 50% error rate) and post-deploy clean spans (120 spans, 0 failed).
    let op_merge = now - Duration::days(3);
    let op_deploy = op_merge + Duration::hours(1);
    env.insert_spans("POST /pay", op_merge - Duration::hours(6), 120, 60, 40)
        .await?;
    env.insert_deploy(op_deploy, Some(env.service_id), sha, None)
        .await?;
    env.insert_spans("POST /pay", op_deploy + Duration::hours(2), 120, 0, 40)
        .await?;

    let mut op_ext = Map::new();
    op_ext.insert(
        "externalWatch".to_string(),
        json!({ "targetInsightId": op_insight.to_string() }),
    );
    let mut op_fix = env
        .insert_fix(None, "Exception", sha, op_merge, None, None, op_ext)
        .await?;
    // First check at deploy + 6h: captures baseline, finds deploy, stays Watching.
    verifier
        .verify_exception_fix(
            &mut op_fix,
            &mut VerifierRun::new(op_deploy + Duration::hours(6)),
        )
        .await?;
    assert_eq!(
        env.read_fix_status(op_fix.id).await?.0.as_deref(),
        Some("Watching")
    );
    // Check at 26h + rollout_grace + 35m (not on measure boundary & !is_new): returns early without settling.
    let not_due = op_deploy
        + Duration::hours(26)
        + Duration::minutes(FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes + 35);
    op_fix.deployed_at = Some(op_deploy);
    verifier
        .verify_exception_fix(&mut op_fix, &mut VerifierRun::new(not_due))
        .await?;
    assert_eq!(
        env.read_fix_status(op_fix.id).await?.0.as_deref(),
        Some("Watching")
    );
    // Check on the hour after 26h: reads clean spans -> Verified and resolves insight.
    let due = on_the_hour(op_deploy, 28);
    verifier
        .verify_exception_fix(&mut op_fix, &mut VerifierRun::new(due))
        .await?;
    assert_eq!(
        env.read_fix_status(op_fix.id).await?.0.as_deref(),
        Some("Verified")
    );
    assert_eq!(env.read_insight_status(op_insight).await?, "Resolved");

    // 5. verify_missing_stack_trace_fix: missing target, thin baseline, full baseline -> Watching -> Verified!
    let mut st_missing_fix = env
        .insert_fix(None, "Exception", sha, op_merge, None, None, Map::new())
        .await?;
    verifier
        .verify_missing_stack_trace_fix(&mut st_missing_fix, &mut VerifierRun::new(now), None)
        .await?;
    assert_eq!(
        env.read_fix_status(st_missing_fix.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    let st_insight = env
        .insert_insight(
            "ExceptionMissingStackTrace",
            None,
            Some("checkout"),
            None,
            Some(json!({
                "exceptionStackTrace": { "serviceId": env.service_id.to_string() }
            })),
        )
        .await?;
    // Seed 20 pre-merge exceptions with 0 stack traces (inside both 7d baseline & 24h guard before-window),
    // and 20 post-deploy exceptions all WITH stack traces.
    env.insert_exceptions(op_merge - Duration::hours(6), 20, 0, None)
        .await?;
    env.insert_exceptions(op_deploy + Duration::hours(2), 20, 20, None)
        .await?;

    let mut st_ext = Map::new();
    st_ext.insert(
        "externalWatch".to_string(),
        json!({ "targetInsightId": st_insight.to_string() }),
    );
    let mut st_fix = env
        .insert_fix(None, "Exception", sha, op_merge, None, None, st_ext)
        .await?;
    // At deploy + 6h: captures baseline, finds deploy, stays Watching.
    verifier
        .verify_exception_fix(
            &mut st_fix,
            &mut VerifierRun::new(op_deploy + Duration::hours(6)),
        )
        .await?;
    assert_eq!(
        env.read_fix_status(st_fix.id).await?.0.as_deref(),
        Some("Watching")
    );
    // Not due at minute 35 -> no-op.
    st_fix.deployed_at = Some(op_deploy);
    verifier
        .verify_exception_fix(&mut st_fix, &mut VerifierRun::new(not_due))
        .await?;
    // Due on the hour -> Verified & resolves insight!
    verifier
        .verify_exception_fix(&mut st_fix, &mut VerifierRun::new(due))
        .await?;
    assert_eq!(
        env.read_fix_status(st_fix.id).await?.0.as_deref(),
        Some("Verified")
    );
    assert_eq!(env.read_insight_status(st_insight).await?, "Resolved");

    Ok(())
}

#[tokio::test]
async fn llm_quality_fix_covers_target_resolution_error_paths_and_queries() -> TestResult {
    let Some(env) = TestEnv::new().await? else {
        return Ok(());
    };
    let verifier = env.verifier();
    let now = Utc::now();
    let sha = "1234567890abcdef1234567890abcdef12345678";

    // Statement builders with all optional filters set (model, operation, agent, version).
    let s1 = build_bad_answer_window_statement(
        env.project_id,
        env.service_id,
        now - Duration::hours(2),
        now,
        Some("gpt-4o"),
        Some("chat"),
        Some("v2.0"),
    );
    assert!(s1.sql.contains("llmOperation") && s1.sql.contains("attributes["));
    let s2 = build_tool_loop_turns_statement(
        env.project_id,
        env.service_id,
        now - Duration::hours(2),
        now,
        Some("triage"),
        Some("gpt-4o"),
        Some("v2.0"),
    );
    assert!(s2.sql.contains("llmAgentName"));
    let s3 = build_tool_loop_conversations_statement(
        env.project_id,
        env.service_id,
        now - Duration::hours(2),
        now,
        Some("triage"),
        Some("v2.0"),
    );
    assert!(s3.sql.contains("cityHash64"));
    let s4 = build_cost_regression_window_statement(
        env.project_id,
        env.service_id,
        now - Duration::hours(2),
        now,
        Some("gpt-4o"),
        Some("chat"),
        Some("v2.0"),
    );
    assert!(s4.sql.contains("countedCost"));

    // 1. Missing AI run -> Unverifiable.
    let mut fix_no_run = env
        .insert_fix(None, "LlmQuality", sha, now, None, None, Map::new())
        .await?;
    verifier
        .verify_llm_quality_fix(&mut fix_no_run, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_fix_status(fix_no_run.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    // 2. Invalid service_id in saved baseline -> Unverifiable.
    let mut bad_base = Map::new();
    bad_base.insert(
        "llmQuality".to_string(),
        json!(LlmQualityFixBaseline {
            kind: LlmQualityFixKind::BadAnswerRate,
            service_id: "not-a-uuid".to_string(),
            service_name: Some("checkout".to_string()),
            model: None,
            operation_name: None,
            agent_name: None,
            provider: None,
            looped_tool_name: None,
            looped_signature_hash: None,
            tool_loop_mode: None,
            regression_driver: None,
            insight_id: None,
            insight_ids: None,
            call_count: 50,
            conversation_count: None,
            bad_answer_count: Some(10),
            bad_answer_rate_percent: Some(20.0),
            looped_conversation_count: None,
            tool_loop_rate_percent: None,
            avg_turns_per_conversation: None,
            avg_cost_per_call_usd: None,
            avg_tokens_per_call: None,
            avg_cost_per_conversation_usd: None,
            avg_tokens_per_conversation: None,
            p99_latency_ms: None,
            latency_span_count: None,
            from: to_iso(now - Duration::days(7)),
            to: to_iso(now),
        }),
    );
    let mut fix_bad_base = env
        .insert_fix(None, "LlmQuality", sha, now, None, None, bad_base)
        .await?;
    verifier
        .verify_llm_quality_fix(&mut fix_bad_base, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_fix_status(fix_bad_base.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    // 3. FixLlmQuality recipe context: resolves service by serviceName, parses signature hash & modes, missing service -> Unverifiable.
    let ctx_missing_svc = json!({
        "llmQualityFix": {
            "privacyRedacted": true,
            "primaryFailureMode": "ToolLoop",
            "request": "Fix agent loop",
            "serviceName": "nonexistent-service",
            "clusters": [{
                "clusterId": "c1",
                "failureMode": "ToolLoop",
                "insightType": LLM_TOOL_LOOP,
                "toolLoopMode": "turns_spike",
                "loopedSignatureHash": "sig:deadbeef1234",
                "regressionDriver": "tokens_per_conversation"
            }]
        }
    });
    let run_no_svc = env
        .insert_run(
            env.project_id,
            None,
            "FixLlmQuality",
            None,
            None,
            Some(ctx_missing_svc),
        )
        .await?;
    let mut fix_no_svc = env
        .insert_fix(
            Some(run_no_svc),
            "LlmQuality",
            sha,
            now,
            None,
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_llm_quality_fix(&mut fix_no_svc, &mut VerifierRun::new(now))
        .await?;
    assert!(env
        .read_fix_status(fix_no_svc.id)
        .await?
        .1
        .as_deref()
        .is_some_and(|s| s.contains("no telemetry service ID")));

    // Resolves by serviceName = "checkout", thin baseline -> Unverifiable (and exercises signature hash + insightIds!).
    let i1 = env
        .insert_insight(
            LLM_TOOL_LOOP,
            Some(env.service_id),
            Some("checkout"),
            None,
            None,
        )
        .await?;
    let ctx_by_name = json!({
        "llmQualityFix": {
            "privacyRedacted": true,
            "primaryFailureMode": "ToolLoop",
            "request": "Fix agent loop",
            "serviceName": "checkout",
            "insightIds": [i1.to_string()],
            "clusters": [{
                "clusterId": "c1",
                "failureMode": "ToolLoop",
                "insightType": LLM_TOOL_LOOP,
                "agentName": "triage",
                "model": "gpt-4o",
                "loopedToolName": "search_docs",
                "loopedSignatureHash": "sig:abcdef0123456789",
                "toolLoopMode": "both"
            }]
        }
    });
    let run_by_name = env
        .insert_run(
            env.project_id,
            None,
            "FixLlmQuality",
            None,
            None,
            Some(ctx_by_name),
        )
        .await?;
    let mut fix_by_name = env
        .insert_fix(
            Some(run_by_name),
            "LlmQuality",
            sha,
            now,
            None,
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_llm_quality_fix(&mut fix_by_name, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_fix_status(fix_by_name.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    // 4. Path 2 (CodeRequest from insight): no insight, missing evidence, missing serviceId for all 3 LLM insight types, wrong insight type.
    let run_no_insight = env
        .insert_run(env.project_id, None, "CodeRequest", None, None, None)
        .await?;
    let mut fix = env
        .insert_fix(
            Some(run_no_insight),
            "LlmQuality",
            sha,
            now,
            None,
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_llm_quality_fix(&mut fix, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_fix_status(fix.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    for (itype, ev, expected_fragment) in [
        (LLM_BAD_ANSWER_SPIKE, None, "no longer available"),
        (
            LLM_BAD_ANSWER_SPIKE,
            Some(json!({ "llmBadAnswer": { "model": "gpt-4o" } })),
            "bad-answer insight has no service ID",
        ),
        (
            LLM_TOOL_LOOP,
            Some(json!({ "llmToolLoop": { "agentName": "triage" } })),
            "tool-loop insight has no service ID",
        ),
        (
            LLM_COST_REGRESSION,
            Some(json!({ "llmCostRegression": { "model": "gpt-4o" } })),
            "LLM cost insight has no service ID",
        ),
        (
            "TraceSlowOperation",
            Some(json!({ "trace": {} })),
            "does not carry LLM quality",
        ),
    ] {
        let ins = env.insert_insight(itype, None, None, None, ev).await?;
        let r = env
            .insert_run(env.project_id, None, "CodeRequest", Some(ins), None, None)
            .await?;
        let mut f = env
            .insert_fix(Some(r), "LlmQuality", sha, now, None, None, Map::new())
            .await?;
        verifier
            .verify_llm_quality_fix(&mut f, &mut VerifierRun::new(now))
            .await?;
        let (st, summary) = env.read_fix_status(f.id).await?;
        assert_eq!(st.as_deref(), Some("Unverifiable"));
        assert!(
            summary
                .as_deref()
                .is_some_and(|s| s.contains(expected_fragment)),
            "expected '{expected_fragment}' in {summary:?}"
        );
    }

    // Valid LlmBadAnswerSpike insight with serviceId:
    // (a) restricted service BEFORE baseline is saved -> Unverifiable (hits read_llm_quality_target L874-889 + pre-baseline restriction L471-481)
    let restricted_svc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'restricted-llm-svc', $3)"#,
    )
    .bind(restricted_svc)
    .bind(env.project_id)
    .bind(format!("rsvc-{}", restricted_svc.simple()))
    .execute(&env.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmObservabilityConnection" (
               "_id", "version", "projectId", "serviceId", "name", "provider",
               "conversationReaders", "isEnabled", "secrets", "storeConversationText"
           )
           VALUES ($1, 1, $2, $3, 'Restricted Conn', 'claude-enterprise', 'admins', TRUE, '{}'::jsonb, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(env.project_id)
    .bind(restricted_svc)
    .execute(&env.pool)
    .await?;
    let ins_bad_restricted = env
        .insert_insight(
            LLM_BAD_ANSWER_SPIKE,
            Some(restricted_svc),
            Some("restricted-llm-svc"),
            None,
            Some(json!({
                "llmBadAnswer": {
                    "serviceId": restricted_svc.to_string(),
                    "serviceName": "restricted-llm-svc",
                    "model": "gpt-4o",
                    "operationName": "chat",
                    "provider": "openai"
                }
            })),
        )
        .await?;
    let run_bad_restricted = env
        .insert_run(
            env.project_id,
            None,
            "CodeRequest",
            Some(ins_bad_restricted),
            None,
            None,
        )
        .await?;
    let mut fix_bad_restricted = env
        .insert_fix(
            Some(run_bad_restricted),
            "LlmQuality",
            sha,
            now - Duration::days(2),
            None,
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_llm_quality_fix(&mut fix_bad_restricted, &mut VerifierRun::new(now))
        .await?;
    let (st_r, sum_r) = env.read_fix_status(fix_bad_restricted.id).await?;
    assert_eq!(st_r.as_deref(), Some("Unverifiable"));
    assert!(sum_r.as_deref().is_some_and(|s| s.contains("restricted")));

    // (b) unrestricted service with valid LlmBadAnswerSpike -> measures baseline & settles thin baseline (L547-552)
    let ins_bad_ok = env
        .insert_insight(
            LLM_BAD_ANSWER_SPIKE,
            Some(env.service_id),
            Some("checkout"),
            None,
            Some(json!({
                "llmBadAnswer": {
                    "serviceId": env.service_id.to_string(),
                    "serviceName": "checkout",
                    "model": "gpt-4o",
                    "operationName": "chat",
                    "provider": "openai"
                }
            })),
        )
        .await?;
    let run_bad_ok = env
        .insert_run(
            env.project_id,
            None,
            "CodeRequest",
            Some(ins_bad_ok),
            None,
            None,
        )
        .await?;
    let mut fix_bad_ok = env
        .insert_fix(
            Some(run_bad_ok),
            "LlmQuality",
            sha,
            now - Duration::days(2),
            None,
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_llm_quality_fix(&mut fix_bad_ok, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_fix_status(fix_bad_ok.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    // Exercise read_exception by explicit exception_id (found + missing) and (None, None)
    let exc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
               "exceptionType", "message", "fingerprint", "occuranceCount", "isResolved", "firstSeenAt", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'TypeError', 'boom', 'fp-watch-1', 4, FALSE, $4, $4)"#,
    )
    .bind(exc_id)
    .bind(env.project_id)
    .bind(env.service_id)
    .bind(now)
    .execute(&env.pool)
    .await?;
    let found_exc = verifier
        .read_exception(&fix_bad_ok, Some(exc_id), None)
        .await?;
    assert_eq!(found_exc.as_ref().map(|e| e.id), Some(exc_id));
    assert!(verifier
        .read_exception(&fix_bad_ok, Some(Uuid::new_v4()), None)
        .await?
        .is_none());
    assert!(verifier
        .read_exception(&fix_bad_ok, None, None)
        .await?
        .is_none());

    // Valid LlmToolLoop insight using topLoopedTools fallback -> thin baseline Unverifiable.
    let loop_ins = env
        .insert_insight(
            LLM_TOOL_LOOP,
            Some(env.service_id),
            Some("checkout"),
            None,
            Some(json!({
                "llmToolLoop": {
                    "agentName": "support",
                    "detectionMode": "repeated_tool_call",
                    "topLoopedTools": [{ "toolName": "get_order", "signatureHash": "sig:12345678" }]
                }
            })),
        )
        .await?;

    // Missing/deleted insight ID -> Unverifiable ("no longer available").
    let missing_ins_run = env
        .insert_run(
            env.project_id,
            None,
            "CodeRequest",
            Some(Uuid::new_v4()),
            None,
            None,
        )
        .await?;
    let mut missing_ins_fix = env
        .insert_fix(
            Some(missing_ins_run),
            "LlmQuality",
            sha,
            now,
            None,
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_llm_quality_fix(&mut missing_ins_fix, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_fix_status(missing_ins_fix.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    // FixLlmQuality redacted taskContext paths for BadAnswerSpike and CostRegression
    // (covers raw_ctx.serviceId/model/agentName fallbacks, invalid signature/mode/driver rejection, and zero-row CH reads).
    for (mode, insight_type) in [
        ("BadAnswerSpike", LLM_BAD_ANSWER_SPIKE),
        ("CostRegression", LLM_COST_REGRESSION),
    ] {
        let ctx_run = env
            .insert_run(
                env.project_id,
                None,
                "FixLlmQuality",
                None,
                None,
                Some(json!({
                    "redactedPromptSummary": true,
                    "request": "Fix LLM quality regression",
                    "primaryFailureMode": mode,
                    "serviceId": env.service_id.to_string(),
                    "serviceName": "checkout",
                    "model": "gpt-4o",
                    "agentName": "triage",
                    "clusters": [{
                        "clusterId": "c1",
                        "failureMode": mode,
                        "insightType": insight_type,
                        "loopedSignatureHash": "not-a-sig",
                        "toolLoopMode": "invalid_mode",
                        "regressionDriver": "invalid_driver"
                    }]
                })),
            )
            .await?;
        let mut ctx_fix = env
            .insert_fix(
                Some(ctx_run),
                "LlmQuality",
                sha,
                now - Duration::days(2),
                None,
                None,
                Map::new(),
            )
            .await?;
        verifier
            .verify_llm_quality_fix(&mut ctx_fix, &mut VerifierRun::new(now))
            .await?;
        assert_eq!(
            env.read_fix_status(ctx_fix.id).await?.0.as_deref(),
            Some("Unverifiable")
        );
    }

    // Unreachable ClickHouse verifier: covers read_or_settle early-return & error mapping
    // on both baseline read (L505/L995/L1046/L1159) and post-deploy read (L645).
    let bad_ch = ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new("http://127.0.0.1:1"))
        .map_err(|e| format!("bad ch client: {e}"))?;
    let bad_verifier =
        FixProductionVerifier::new(env.pool.clone(), Arc::clone(&env.service), bad_ch);
    let bad_run = env
        .insert_run(
            env.project_id,
            None,
            "CodeRequest",
            Some(loop_ins),
            None,
            None,
        )
        .await?;
    let mut bad_base_fix = env
        .insert_fix(
            Some(bad_run),
            "LlmQuality",
            sha,
            now - Duration::hours(2),
            None,
            None,
            Map::new(),
        )
        .await?;
    // Not yet past 14-day deploy wait -> retryable CH read error propagates (Err) without settling.
    assert!(bad_verifier
        .verify_llm_quality_fix(&mut bad_base_fix, &mut VerifierRun::new(now))
        .await
        .is_err());
    assert_ne!(
        env.read_fix_status(bad_base_fix.id).await?.0.as_deref(),
        Some("Verified")
    );
    // Past 14-day deploy wait with unreachable CH -> settles Unverifiable on CostRegression & BadAnswerRate!
    for (kind, mode_str, itype) in [
        (
            LlmQualityFixKind::BadAnswerRate,
            "BadAnswerSpike",
            LLM_BAD_ANSWER_SPIKE,
        ),
        (
            LlmQualityFixKind::CostRegression,
            "CostRegression",
            LLM_COST_REGRESSION,
        ),
    ] {
        let r = env
            .insert_run(
                env.project_id,
                None,
                "FixLlmQuality",
                None,
                None,
                Some(json!({
                    "redactedPromptSummary": true,
                    "request": "Fix LLM quality",
                    "primaryFailureMode": mode_str,
                    "serviceId": env.service_id.to_string(),
                    "clusters": [{
                        "clusterId": "c1",
                        "failureMode": mode_str,
                        "insightType": itype
                    }]
                })),
            )
            .await?;
        let mut f = env
            .insert_fix(
                Some(r),
                "LlmQuality",
                sha,
                now - Duration::days(20),
                None,
                None,
                Map::new(),
            )
            .await?;
        bad_verifier
            .verify_llm_quality_fix(&mut f, &mut VerifierRun::new(now))
            .await?;
        assert_eq!(
            env.read_fix_status(f.id).await?.0.as_deref(),
            Some("Unverifiable"),
            "kind={kind:?}"
        );
    }
    // Post-deploy unreachable CH on due window (L645) -> stays Watching before max_watch_days.
    let mut post_bad_base = Map::new();
    post_bad_base.insert(
        "llmQuality".to_string(),
        json!(LlmQualityFixBaseline {
            kind: LlmQualityFixKind::BadAnswerRate,
            service_id: env.service_id.to_string(),
            service_name: Some("checkout".to_string()),
            model: Some("gpt-4o".to_string()),
            operation_name: None,
            agent_name: None,
            provider: None,
            looped_tool_name: None,
            looped_signature_hash: None,
            tool_loop_mode: None,
            regression_driver: None,
            insight_id: None,
            insight_ids: None,
            call_count: 100,
            conversation_count: None,
            bad_answer_count: Some(40),
            bad_answer_rate_percent: Some(40.0),
            looped_conversation_count: None,
            tool_loop_rate_percent: None,
            avg_turns_per_conversation: None,
            avg_cost_per_call_usd: None,
            avg_tokens_per_call: None,
            avg_cost_per_conversation_usd: None,
            avg_tokens_per_conversation: None,
            p99_latency_ms: None,
            latency_span_count: None,
            from: to_iso(now - Duration::days(10)),
            to: to_iso(now - Duration::days(3)),
        }),
    );
    let post_bad_deploy = now - Duration::hours(28);
    let mut post_bad_fix = env
        .insert_fix(
            None,
            "LlmQuality",
            sha,
            post_bad_deploy - Duration::hours(2),
            Some(post_bad_deploy),
            None,
            post_bad_base.clone(),
        )
        .await?;
    assert!(bad_verifier
        .verify_llm_quality_fix(
            &mut post_bad_fix,
            &mut VerifierRun::new(on_the_hour(post_bad_deploy, 28)),
        )
        .await
        .is_err());
    assert_eq!(
        env.read_fix_status(post_bad_fix.id).await?.0.as_deref(),
        Some("Watching")
    );
    // Past max_watch_days with unreachable CH -> settles Unverifiable via read_or_settle (L645)!
    let mut post_over_fix = env
        .insert_fix(
            None,
            "LlmQuality",
            sha,
            now - Duration::days(20),
            Some(now - Duration::days(18)),
            None,
            post_bad_base,
        )
        .await?;
    bad_verifier
        .verify_llm_quality_fix(
            &mut post_over_fix,
            &mut VerifierRun::new(on_the_hour(now - Duration::days(18), 18 * 24)),
        )
        .await?;
    assert_eq!(
        env.read_fix_status(post_over_fix.id).await?.0.as_deref(),
        Some("Unverifiable")
    );
    // Inverted window (deployed_at in the future relative to now -> L976 empty measure)
    // and ToolLoop with empty looped_tool_name (L1114) on real CH!
    let mut tl_any_base = Map::new();
    tl_any_base.insert(
        "llmQuality".to_string(),
        json!(LlmQualityFixBaseline {
            kind: LlmQualityFixKind::ToolLoop,
            service_id: env.service_id.to_string(),
            service_name: Some("checkout".to_string()),
            model: None,
            operation_name: None,
            agent_name: None,
            provider: None,
            looped_tool_name: None,
            looped_signature_hash: None,
            tool_loop_mode: Some("repeated_tool_call".to_string()),
            regression_driver: None,
            insight_id: None,
            insight_ids: None,
            call_count: 100,
            conversation_count: Some(25),
            bad_answer_count: None,
            bad_answer_rate_percent: None,
            looped_conversation_count: Some(10),
            tool_loop_rate_percent: Some(40.0),
            avg_turns_per_conversation: Some(5.0),
            avg_cost_per_call_usd: None,
            avg_tokens_per_call: None,
            avg_cost_per_conversation_usd: None,
            avg_tokens_per_conversation: None,
            p99_latency_ms: None,
            latency_span_count: None,
            from: to_iso(now - Duration::days(10)),
            to: to_iso(now - Duration::days(3)),
        }),
    );
    let mut tl_any_fix = env
        .insert_fix(
            None,
            "LlmQuality",
            sha,
            post_bad_deploy - Duration::hours(2),
            Some(post_bad_deploy),
            None,
            tl_any_base,
        )
        .await?;
    verifier
        .verify_llm_quality_fix(
            &mut tl_any_fix,
            &mut VerifierRun::new(on_the_hour(post_bad_deploy, 28)),
        )
        .await?;

    // Restricted LLM service check (claude-enterprise with non-everyone readers -> Unverifiable!)
    let restricted_svc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "isArchived")
           VALUES ($1, 1, $2, 'copilot-svc', $3, FALSE)"#,
    )
    .bind(restricted_svc)
    .bind(env.project_id)
    .bind(format!("copilot-{}", restricted_svc.simple()))
    .execute(&env.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmObservabilityConnection" (
               "_id", "version", "projectId", "serviceId", "name", "provider",
               "conversationReaders", "isEnabled", "secrets", "storeConversationText"
           )
           VALUES ($1, 1, $2, $3, 'Claude Ent', 'claude-enterprise', 'admins', TRUE, '{}'::jsonb, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(env.project_id)
    .bind(restricted_svc)
    .execute(&env.pool)
    .await?;
    let mut restricted_base = Map::new();
    restricted_base.insert(
        "llmQuality".to_string(),
        json!(LlmQualityFixBaseline {
            kind: LlmQualityFixKind::BadAnswerRate,
            service_id: restricted_svc.to_string(),
            service_name: Some("copilot-svc".to_string()),
            model: Some("claude-3-7".to_string()),
            operation_name: None,
            agent_name: None,
            provider: None,
            looped_tool_name: None,
            looped_signature_hash: None,
            tool_loop_mode: None,
            regression_driver: None,
            insight_id: None,
            insight_ids: None,
            call_count: 100,
            conversation_count: None,
            bad_answer_count: Some(40),
            bad_answer_rate_percent: Some(40.0),
            looped_conversation_count: None,
            tool_loop_rate_percent: None,
            avg_turns_per_conversation: None,
            avg_cost_per_call_usd: None,
            avg_tokens_per_call: None,
            avg_cost_per_conversation_usd: None,
            avg_tokens_per_conversation: None,
            p99_latency_ms: None,
            latency_span_count: None,
            from: to_iso(now - Duration::days(7)),
            to: to_iso(now),
        }),
    );
    let mut restricted_fix = env
        .insert_fix(
            None,
            "LlmQuality",
            sha,
            now - Duration::days(2),
            Some(now - Duration::days(1)),
            None,
            restricted_base,
        )
        .await?;
    verifier
        .verify_llm_quality_fix(&mut restricted_fix, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_fix_status(restricted_fix.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    // Not-due check (has_run_a_day && !shipped.is_new && !is_measure_due -> leaves status untouched!)
    let deployed_nd = now - Duration::hours(30);
    let mut nd_base = Map::new();
    nd_base.insert(
        "llmQuality".to_string(),
        json!(LlmQualityFixBaseline {
            kind: LlmQualityFixKind::CostRegression,
            service_id: env.service_id.to_string(),
            service_name: Some("checkout".to_string()),
            model: Some("gpt-4o".to_string()),
            operation_name: None,
            agent_name: None,
            provider: None,
            looped_tool_name: None,
            looped_signature_hash: None,
            tool_loop_mode: None,
            regression_driver: None,
            insight_id: None,
            insight_ids: None,
            call_count: 100,
            conversation_count: None,
            bad_answer_count: None,
            bad_answer_rate_percent: None,
            looped_conversation_count: None,
            tool_loop_rate_percent: None,
            avg_turns_per_conversation: None,
            avg_cost_per_call_usd: Some(0.05),
            avg_tokens_per_call: Some(1000.0),
            avg_cost_per_conversation_usd: None,
            avg_tokens_per_conversation: None,
            p99_latency_ms: None,
            latency_span_count: None,
            from: to_iso(deployed_nd - Duration::days(7)),
            to: to_iso(deployed_nd),
        }),
    );
    let mut nd_fix = env
        .insert_fix(
            None,
            "LlmQuality",
            sha,
            deployed_nd - Duration::hours(2),
            Some(deployed_nd),
            None,
            nd_base,
        )
        .await?;
    let off_hour = deployed_nd + Duration::hours(26) + Duration::minutes(35);
    verifier
        .verify_llm_quality_fix(&mut nd_fix, &mut VerifierRun::new(off_hour))
        .await?;
    assert_eq!(
        env.read_fix_status(nd_fix.id).await?.0.as_deref(),
        Some("Watching")
    );
    let loop_run = env
        .insert_run(
            env.project_id,
            None,
            "CodeRequest",
            Some(loop_ins),
            None,
            None,
        )
        .await?;
    let mut loop_fix = env
        .insert_fix(
            Some(loop_run),
            "LlmQuality",
            sha,
            now,
            None,
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_llm_quality_fix(&mut loop_fix, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_fix_status(loop_fix.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    // Valid LlmCostRegression insight -> thin baseline Unverifiable.
    let cost_ins = env
        .insert_insight(
            LLM_COST_REGRESSION,
            Some(env.service_id),
            Some("checkout"),
            None,
            Some(json!({
                "llmCostRegression": {
                    "model": "gpt-4o",
                    "operationName": "chat",
                    "regressionDriver": "cost_per_call"
                }
            })),
        )
        .await?;
    let cost_run = env
        .insert_run(
            env.project_id,
            None,
            "CodeRequest",
            Some(cost_ins),
            None,
            None,
        )
        .await?;
    let mut cost_fix = env
        .insert_fix(
            Some(cost_run),
            "LlmQuality",
            sha,
            now,
            None,
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_llm_quality_fix(&mut cost_fix, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_fix_status(cost_fix.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    Ok(())
}

#[tokio::test]
async fn rum_ux_fix_covers_task_context_targets_statements_and_fallback_paths() -> TestResult {
    let Some(env) = TestEnv::new().await? else {
        return Ok(());
    };
    let verifier = env.verifier();
    let now = Utc::now();
    let sha = "abcdefabcdefabcdefabcdefabcdefabcdefabcd";
    let app_id = Uuid::new_v4();

    // Statement builders covering all filter combinations.
    let fs1 = frustration_measure_statement(
        env.project_id,
        app_id,
        false,
        now - Duration::hours(24),
        now,
        Some("1.2.3"),
    );
    assert!(fs1.sql.contains("sessionAppVersion ="));
    let ws1 = web_vitals_measure_statement(
        env.project_id,
        app_id,
        CoreWebVital::Cls,
        Some("custom.cls.metric"),
        Some("/checkout"),
        now - Duration::hours(24),
        now,
        Some("1.2.3"),
    );
    // Its attributes are read of the points that are left by what takes less to read.
    for asked in ws1.sql.split(" WHERE TRUE").skip(1) {
        let in_turn = [
            " AND projectId = ",
            "time >= ",
            "aggregationTemporality",
            "attributes['app.version']",
        ];
        let places = in_turn.map(|part| asked.find(part));
        assert!(
            places.iter().all(Option::is_some) && places.is_sorted(),
            "{places:?}: {asked}"
        );
    }
    let inf = inferred_funnel_measure_statement(
        env.project_id,
        app_id,
        "page:/cart",
        "page:/checkout",
        now - Duration::hours(24),
        now,
    );
    assert!(inf.sql.contains("RumProductAnalyticsEventV1"));

    // 1. Missing run -> Unverifiable.
    let mut fix_no_run = env
        .insert_fix(None, "RumUx", sha, now, None, None, Map::new())
        .await?;
    verifier
        .verify_rum_ux_fix(&mut fix_no_run, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_fix_status(fix_no_run.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    // 2. Invalid rum_application_id in saved baseline -> Unverifiable.
    let mut bad_base = Map::new();
    bad_base.insert(
        "rumUx".to_string(),
        json!(RumUxFixBaseline {
            kind: RumUxFixKind::Frustration,
            rum_application_id: "invalid-uuid".to_string(),
            rum_application_name: Some("web".to_string()),
            insight_id: None,
            route: None,
            dominant_signal: None,
            element_or_signal: None,
            vital_key: None,
            vital_name: None,
            saved_view_id: None,
            funnel_name: None,
            funnel_source: None,
            step_index: None,
            from_step_kind: None,
            from_step_name: None,
            to_step_kind: None,
            to_step_name: None,
            baseline_frustration_rate: Some(0.5),
            baseline_p75: None,
            baseline_conversion_rate_percent: None,
            prior_healthy_conversion_rate_percent: None,
            baseline_sample_count: 100.0,
            from: to_iso(now - Duration::hours(24)),
            to: to_iso(now),
        }),
    );
    let mut fix_bad_base = env
        .insert_fix(None, "RumUx", sha, now, None, None, bad_base)
        .await?;
    verifier
        .verify_rum_ux_fix(&mut fix_bad_base, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_fix_status(fix_bad_base.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    // 3. FixRumUx task contexts: no evidence -> Unverifiable; Frustration, WebVitals (inp), Funnel (saved-funnel missing view fallback).
    for (ctx, expected_status) in [
        (
            json!({ "rumUxFix": { "kind": "Frustration", "rumApplicationId": app_id.to_string() } }),
            "Unverifiable",
        ),
        (
            json!({
                "rumUxFix": {
                    "kind": "Frustration",
                    "rumApplicationId": app_id.to_string(),
                    "rumApplicationName": "shop-web",
                    "failingSelector": "#pay-btn",
                    "frustration": { "dominantSignal": "rage_click" },
                    "browserErrors": ["TypeError"]
                }
            }),
            "Unverifiable",
        ),
        (
            json!({
                "rumUxFix": {
                    "kind": "WebVitals",
                    "rumApplicationId": app_id.to_string(),
                    "route": "/checkout",
                    "webVitals": { "vitalKey": "inp", "recentP75": 450.0, "baselineP75": 120.0 }
                }
            }),
            "Unverifiable",
        ),
        (
            json!({
                "rumUxFix": {
                    "kind": "Funnel",
                    "rumApplicationId": app_id.to_string(),
                    "funnel": {
                        "savedViewId": Uuid::new_v4().to_string(),
                        "funnelName": "Checkout",
                        "funnelSource": "saved-funnel",
                        "stepIndex": 1,
                        "fromStepKind": "page",
                        "fromStepName": "/cart",
                        "toStepKind": "page",
                        "toStepName": "/pay",
                        "recentConversionRatePercent": 20.0,
                        "baselineConversionRatePercent": 60.0
                    }
                }
            }),
            "Unverifiable",
        ),
    ] {
        let run_id = env
            .insert_run(env.project_id, None, "FixRumUx", None, None, Some(ctx))
            .await?;
        let mut fix = env
            .insert_fix(Some(run_id), "RumUx", sha, now, None, None, Map::new())
            .await?;
        verifier
            .verify_rum_ux_fix(&mut fix, &mut VerifierRun::new(now))
            .await?;
        assert_eq!(
            env.read_fix_status(fix.id).await?.0.as_deref(),
            Some(expected_status)
        );
    }

    // 4. Live RumSessionV1 + MetricItemV3 version reporting & post-deploy check for Frustration (no route) and WebVitals.
    let merged = now - Duration::days(3);
    let deployed = merged + Duration::hours(1);
    let post = deployed + Duration::hours(2);
    let sess_lines: String = (0..30)
        .map(|i| {
            let t = post + Duration::seconds(i);
            format!(
                "{}\n",
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "projectId": env.project_id.to_string(),
                    "rumApplicationId": app_id.to_string(),
                    "sessionId": format!("sess-{i}"),
                    "startTime": precise(t),
                    "lastActivityAt": precise(t),
                    "entryUrl": "https://shop.example/checkout",
                    "routes": ["/checkout"],
                    "appVersion": "v2.5.0",
                    "rageClickCount": 0,
                    "deadClickCount": 0,
                    "errorClickCount": 0,
                    "refreshRageCount": 0,
                    "customSignalFrustrationCount": 0,
                    "version": 1,
                    "retentionDate": to_sec(t + Duration::days(30)),
                })
            )
        })
        .collect();
    env.clickhouse
        .insert_json_each_row_bytes("RumSessionV1Local", sess_lines.as_bytes())
        .await?;

    let mut frust_base = Map::new();
    frust_base.insert(
        "rumUx".to_string(),
        json!(RumUxFixBaseline {
            kind: RumUxFixKind::Frustration,
            rum_application_id: app_id.to_string(),
            rum_application_name: Some("shop-web".to_string()),
            insight_id: None,
            route: None,
            dominant_signal: Some("rage_click".to_string()),
            element_or_signal: None,
            vital_key: None,
            vital_name: None,
            saved_view_id: None,
            funnel_name: None,
            funnel_source: None,
            step_index: None,
            from_step_kind: None,
            from_step_name: None,
            to_step_kind: None,
            to_step_name: None,
            baseline_frustration_rate: Some(0.8),
            baseline_p75: None,
            baseline_conversion_rate_percent: None,
            prior_healthy_conversion_rate_percent: None,
            baseline_sample_count: 50.0,
            from: to_iso(merged - Duration::hours(24)),
            to: to_iso(merged),
        }),
    );
    let mut frust_fix = env
        .insert_fix(
            None,
            "RumUx",
            sha,
            merged,
            Some(deployed),
            Some("v2.5.0"),
            frust_base,
        )
        .await?;
    let due = on_the_hour(deployed, 28);
    verifier
        .verify_rum_ux_fix(&mut frust_fix, &mut VerifierRun::new(due))
        .await?;
    assert_eq!(
        env.read_fix_status(frust_fix.id).await?.0.as_deref(),
        Some("Verified")
    );

    // WebVitals with app.version reported on MetricItemV3.
    let metric_lines: String = (0..30)
        .map(|i| {
            let t = post + Duration::seconds(i);
            format!(
                "{}\n",
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "projectId": env.project_id.to_string(),
                    "primaryEntityId": app_id.to_string(),
                    "primaryEntityType": "RealUserMonitor",
                    "name": "web.vitals.lcp",
                    "time": precise(t),
                    "timeUnixNano": t.timestamp_nanos_opt().unwrap_or_default(),
                    "metricPointType": "Gauge",
                    "value": 1200.0,
                    "attributes": { "app.version": "v2.5.0", "app.route": "/checkout" },
                    "entityKeys": [],
                    "retentionDate": to_sec(t + Duration::days(30)),
                    "createdAt": to_sec(t),
                })
            )
        })
        .collect();
    env.clickhouse
        .insert_json_each_row_bytes("MetricItemV3Local", metric_lines.as_bytes())
        .await?;
    let mut vitals_base = Map::new();
    vitals_base.insert(
        "rumUx".to_string(),
        json!(RumUxFixBaseline {
            kind: RumUxFixKind::WebVitals,
            rum_application_id: app_id.to_string(),
            rum_application_name: Some("shop-web".to_string()),
            insight_id: None,
            route: Some("/checkout".to_string()),
            dominant_signal: None,
            element_or_signal: None,
            vital_key: Some("lcp".to_string()),
            vital_name: Some("web.vitals.lcp".to_string()),
            saved_view_id: None,
            funnel_name: None,
            funnel_source: None,
            step_index: None,
            from_step_kind: None,
            from_step_name: None,
            to_step_kind: None,
            to_step_name: None,
            baseline_frustration_rate: None,
            baseline_p75: Some(4200.0),
            baseline_conversion_rate_percent: None,
            prior_healthy_conversion_rate_percent: None,
            baseline_sample_count: 50.0,
            from: to_iso(merged - Duration::hours(24)),
            to: to_iso(merged),
        }),
    );
    let mut vitals_fix = env
        .insert_fix(
            None,
            "RumUx",
            sha,
            merged,
            Some(deployed),
            Some("v2.5.0"),
            vitals_base,
        )
        .await?;
    verifier
        .verify_rum_ux_fix(&mut vitals_fix, &mut VerifierRun::new(due))
        .await?;
    assert_eq!(
        env.read_fix_status(vitals_fix.id).await?.0.as_deref(),
        Some("Verified")
    );

    Ok(())
}

#[tokio::test]
async fn metric_fix_covers_all_insight_and_outside_watch_targets_and_verdicts() -> TestResult {
    let Some(env) = TestEnv::new().await? else {
        return Ok(());
    };
    let verifier = env.verifier();
    let now = Utc::now();
    let sha = "fedcba9876543210fedcba9876543210fedcba98";

    // 1. Missing run & missing external watch -> Unverifiable.
    let mut no_run = env
        .insert_fix(None, "MetricHealth", sha, now, None, None, Map::new())
        .await?;
    verifier
        .verify_metric_fix(&mut no_run, &mut VerifierRun::new(now))
        .await?;
    assert!(env
        .read_fix_status(no_run.id)
        .await?
        .1
        .as_deref()
        .is_some_and(|s| s.contains("no longer exists")));

    // 2. Run with no insight -> Unverifiable; run with missing insight -> Unverifiable.
    let r_no_ins = env
        .insert_run(env.project_id, None, "CodeRequest", None, None, None)
        .await?;
    let mut f_no_ins = env
        .insert_fix(
            Some(r_no_ins),
            "MetricHealth",
            sha,
            now,
            None,
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_metric_fix(&mut f_no_ins, &mut VerifierRun::new(now))
        .await?;
    assert!(env
        .read_fix_status(f_no_ins.id)
        .await?
        .1
        .as_deref()
        .is_some_and(|s| s.contains("names no metric insight")));

    // 3. Insight target refusals: MetricDrift missing drift, missing service/evidence, HighCardinality Name/Attr missing fields, HistogramBuckets missing metricName, unknown type.
    for (itype, svc_id, ev, expected) in [
        (
            "MetricDrift",
            Some(env.service_id),
            None,
            "metric drift insight",
        ),
        (
            "MetricHighCardinality",
            None,
            None,
            "names no service or evidence",
        ),
        (
            "MetricHighCardinality",
            Some(env.service_id),
            Some(json!({ "metric": { "shape": "Name" } })),
            "names no metric name pattern",
        ),
        (
            "MetricHighCardinality",
            Some(env.service_id),
            Some(json!({ "metric": { "shape": "Attribute", "metricName": "http.req" } })),
            "names no metric or attribute key",
        ),
        (
            "MetricHistogramBuckets",
            Some(env.service_id),
            Some(json!({ "metric": {} })),
            "histogram bucket insight names no metric",
        ),
        (
            "TraceSlowOperation",
            Some(env.service_id),
            Some(json!({ "metric": {} })),
            "not a metric problem",
        ),
    ] {
        let ins = env
            .insert_insight(itype, svc_id, Some("checkout"), None, ev)
            .await?;
        let r = env
            .insert_run(env.project_id, None, "CodeRequest", Some(ins), None, None)
            .await?;
        let mut f = env
            .insert_fix(Some(r), "MetricHealth", sha, now, None, None, Map::new())
            .await?;
        verifier
            .verify_metric_fix(&mut f, &mut VerifierRun::new(now))
            .await?;
        let (st, summary) = env.read_fix_status(f.id).await?;
        assert_eq!(st.as_deref(), Some("Unverifiable"));
        assert!(
            summary.as_deref().is_some_and(|s| s.contains(expected)),
            "expected '{expected}' in {summary:?}"
        );
    }

    // 4. Outside PR metric target refusals (no kind, no service, HighCardinalityAttribute, HighCardinalityName, HistogramBuckets, MetricDrift).
    for (ext, expected) in [
        (json!({}), "names no metric health check kind"),
        (
            json!({ "targetMetricKind": "MissingMetrics" }),
            "names no service",
        ),
        (
            json!({
                "targetMetricKind": "HighCardinalityAttribute",
                "targetServiceId": env.service_id.to_string(),
                "targetMetricName": "http.req"
            }),
            "names no metric or attribute key",
        ),
        (
            json!({
                "targetMetricKind": "HighCardinalityName",
                "targetServiceId": env.service_id.to_string()
            }),
            "names no metric name pattern",
        ),
        (
            json!({
                "targetMetricKind": "HistogramBuckets",
                "targetServiceId": env.service_id.to_string()
            }),
            "names no metric name",
        ),
        (
            json!({ "targetMetricKind": "MetricDrift" }),
            "names no metric name",
        ),
    ] {
        let mut base = Map::new();
        base.insert("externalWatch".to_string(), ext);
        let mut f = env
            .insert_fix(None, "MetricHealth", sha, now, None, None, base)
            .await?;
        verifier
            .verify_metric_fix(&mut f, &mut VerifierRun::new(now))
            .await?;
        let (st, summary) = env.read_fix_status(f.id).await?;
        assert_eq!(st.as_deref(), Some("Unverifiable"));
        assert!(
            summary.as_deref().is_some_and(|s| s.contains(expected)),
            "expected '{expected}' in {summary:?}"
        );
    }

    // 5. Valid outside targets for MissingRequestMetrics & MetricDrift (plus live ClickHouse recovery -> Verified).
    let merged = now - Duration::days(3);
    let deployed = merged + Duration::hours(1);
    let post = deployed + Duration::hours(2);
    // Insert 110 spans + 110 http.server.duration points post-deploy for MissingRequestMetrics.
    env.insert_spans("GET /items", post, 110, 0, 20).await?;
    let m_lines: String = (0..110)
        .map(|i| {
            let t = post + Duration::seconds(i);
            format!(
                "{}\n",
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "projectId": env.project_id.to_string(),
                    "primaryEntityId": env.service_id.to_string(),
                    "primaryEntityType": "OpenTelemetry",
                    "name": "http.server.duration",
                    "time": precise(t),
                    "timeUnixNano": t.timestamp_nanos_opt().unwrap_or_default(),
                    "metricPointType": "Gauge",
                    "value": 10.0,
                    "attributes": {},
                    "entityKeys": [],
                    "retentionDate": to_sec(t + Duration::days(30)),
                    "createdAt": to_sec(t),
                })
            )
        })
        .collect();
    env.clickhouse
        .insert_json_each_row_bytes("MetricItemV3Local", m_lines.as_bytes())
        .await?;

    let mut req_base = Map::new();
    req_base.insert(
        "metricHealth".to_string(),
        json!(MetricHealthFixBaseline {
            kind: MetricHealthFixKind::MissingRequestMetrics,
            service_id: Some(env.service_id.to_string()),
            insight_id: None,
            metric_name: None,
            attribute_key: None,
            name_pattern: None,
            bucket_problem: None,
            baseline_value: 0.0,
            target_value: None,
            sample_count: 100.0,
            has_no_buckets: false,
            from: to_iso(merged - Duration::days(7)),
            to: to_iso(merged),
        }),
    );
    let mut req_fix = env
        .insert_fix(
            None,
            "MetricHealth",
            sha,
            merged,
            Some(deployed),
            None,
            req_base,
        )
        .await?;
    let due = on_the_hour(deployed, 28);
    verifier
        .verify_metric_fix(&mut req_fix, &mut VerifierRun::new(due))
        .await?;
    assert_eq!(
        env.read_fix_status(req_fix.id).await?.0.as_deref(),
        Some("Verified")
    );

    // Valid outside HighCardinalityName target -> baseline captured -> thin Unverifiable.
    let mut name_ext = Map::new();
    name_ext.insert(
        "externalWatch".to_string(),
        json!({
            "targetMetricKind": "HighCardinalityName",
            "targetServiceId": env.service_id.to_string(),
            "targetMetricNamePattern": "job.{id}.duration"
        }),
    );
    let mut name_fix = env
        .insert_fix(None, "MetricHealth", sha, now, None, None, name_ext)
        .await?;
    verifier
        .verify_metric_fix(&mut name_fix, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_fix_status(name_fix.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    // Valid outside MetricDrift target -> baseline captured -> thin Unverifiable.
    let mut drift_ext = Map::new();
    drift_ext.insert(
        "externalWatch".to_string(),
        json!({
            "targetMetricKind": "MetricDrift",
            "targetServiceId": env.service_id.to_string(),
            "targetMetricName": "http.server.duration",
            "targetMetricTargetValue": 10.0
        }),
    );
    let mut drift_fix = env
        .insert_fix(None, "MetricHealth", sha, now, None, None, drift_ext)
        .await?;
    verifier
        .verify_metric_fix(&mut drift_fix, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_fix_status(drift_fix.id).await?.0.as_deref(),
        Some("Unverifiable")
    );

    // Metric insight target parsing & measurement branches across all MetricHealth insight types!
    for (itype, svc_opt, ev) in [
        ("MetricDrift", None, Some(json!({ "metricDrift": {} }))),
        ("MetricHighCardinality", None, None),
        (
            "MetricHighCardinality",
            Some(env.service_id),
            Some(json!({ "metric": { "shape": "Name" } })),
        ),
        (
            "MetricHighCardinality",
            Some(env.service_id),
            Some(json!({ "metric": { "shape": "Name", "namePattern": "job.{id}.ms" } })),
        ),
        (
            "MetricHighCardinality",
            Some(env.service_id),
            Some(json!({ "metric": { "shape": "Attribute" } })),
        ),
        (
            "MetricHighCardinality",
            Some(env.service_id),
            Some(
                json!({ "metric": { "shape": "Attribute", "metricName": "http.req", "attributeKey": "user_id" } }),
            ),
        ),
        (
            "MetricHistogramBuckets",
            Some(env.service_id),
            Some(json!({ "metric": {} })),
        ),
        (
            "MetricHistogramBuckets",
            Some(env.service_id),
            Some(
                json!({ "metric": { "metricName": "http.duration", "bucketProblem": "no_buckets" } }),
            ),
        ),
        (
            "MetricMissingMetrics",
            Some(env.service_id),
            Some(json!({ "metric": {} })),
        ),
        (
            "MetricMissingRequestMetrics",
            Some(env.service_id),
            Some(json!({ "metric": {} })),
        ),
        (
            "TraceSlowOperation",
            Some(env.service_id),
            Some(json!({ "metric": {} })),
        ),
    ] {
        let ins = env
            .insert_insight(itype, svc_opt, Some("checkout"), None, ev)
            .await?;
        let r = env
            .insert_run(env.project_id, None, "CodeRequest", Some(ins), None, None)
            .await?;
        let mut f = env
            .insert_fix(Some(r), "MetricHealth", sha, now, None, None, Map::new())
            .await?;
        verifier
            .verify_metric_fix(&mut f, &mut VerifierRun::new(now))
            .await?;
        assert!(
            matches!(
                env.read_fix_status(f.id).await?.0.as_deref(),
                Some("Unverifiable" | "AwaitingDeploy")
            ),
            "itype={itype}"
        );
    }

    Ok(())
}
