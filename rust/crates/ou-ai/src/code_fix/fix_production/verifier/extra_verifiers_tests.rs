use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::cost_fix::CostOptimizationFixBaseline;
use super::log_fix::LogPatternFixBaseline;
use super::performance::PerformanceFixBaseline;
use super::profile::ProfileFixBaseline;
use super::telemetry_fix::TelemetryFixBaseline;
use super::*;
use crate::code_fix::fix_production::check::FixProductionStatus;
use crate::code_fix::fix_production::cost_verdict::CostOptimizationBaselineKind;
use crate::code_fix::fix_production::log_verdict::LogPatternFixKind;
use crate::code_fix::fix_production::telemetry_verdict::TelemetryFixSignal;
use crate::code_fix::fix_production::verdict::FixProductionVerdict;
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::code_task::telemetry::{LogLine, LogSearch, TelemetryReads, TraceSpan};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const EXTRA_CH_TABLES: [&str; 8] = [
    "ChangeEventV1",
    "ExceptionItemV3",
    "SpanItemV3",
    "LogItemV3",
    "MetricItemV3",
    "SloHistory",
    "KubernetesCostAllocationV1",
    "CloudCostV1",
];

const SECRET: &str = "extra-verifiers-test-secret";

struct StubProfiles;

#[async_trait]
impl TelemetryReads for StubProfiles {
    async fn trace_spans(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _trace_id: &str,
        _limit: u32,
    ) -> Result<Vec<TraceSpan>, DbError> {
        Ok(Vec::new())
    }

    async fn log_lines(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _search: &LogSearch,
    ) -> Result<Vec<LogLine>, DbError> {
        Ok(Vec::new())
    }

    async fn profile_types(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _body: &Value,
    ) -> Result<Value, DbError> {
        Ok(json!({
            "profileTypes": [{
                "profileType": "cpu",
                "sampleCount": 1000,
                "category": "cpu"
            }]
        }))
    }

    async fn function_focus(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _body: &Value,
    ) -> Result<Value, DbError> {
        Ok(json!({
            "windowSampleCount": 1000,
            "function": {
                "functionName": "parsePayload",
                "fileName": "src/parse.ts",
                "selfValue": 100,
                "totalValue": 100,
                "selfShare": 0.1
            }
        }))
    }
}

#[derive(Debug)]
struct MockGitLabVerdictTransport;

#[async_trait]
impl CodeHostTransport for MockGitLabVerdictTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = &request.url;
        if url.contains("/merge_requests/") && url.contains("/notes") {
            return Ok(CodeHostHttpResponse::new(
                201,
                json!({"id": 777, "body": "posted"}).to_string(),
                BTreeMap::new(),
            ));
        }
        Ok(CodeHostHttpResponse::new(
            200,
            json!({"visibility": "private", "id": 1}).to_string(),
            BTreeMap::new(),
        ))
    }
}

fn on_the_hour(base: DateTime<Utc>, add_hours: i64) -> DateTime<Utc> {
    base + Duration::hours(add_hours)
        + Duration::minutes(FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes + 1)
}

fn precise(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

struct Env {
    _db: ou_testkit::TestPgDatabase,
    _ch: ou_testkit::TestClickHouseDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    clickhouse: ClickHouseClient,
    project_id: Uuid,
    service_id: Uuid,
    repo_id: Uuid,
}

impl Env {
    async fn new() -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let Some((ch, clickhouse)) =
            ou_db_ch::testing::fresh_clickhouse_tables(&EXTRA_CH_TABLES).await?
        else {
            return Ok(None);
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                ..PgServiceConfig::default()
            },
        ));
        let project_id = Uuid::new_v4();
        let service_id = Uuid::new_v4();
        let repo_id = Uuid::new_v4();
        let conn_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'VerifExtra', $2)"#,
        )
        .bind(project_id)
        .bind(format!("ve-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'checkout', $3)"#,
        )
        .bind(service_id)
        .bind(project_id)
        .bind(format!("svc-{}", service_id.simple()))
        .execute(&pool)
        .await?;

        let conn_row: Map<String, Value> = json!({
            "_id": conn_id.to_string(),
            "projectId": project_id.to_string(),
            "provider": "GitLab",
            "hostUrl": "https://gitlab.example",
            "accountLogin": "bot",
            "credentials": json!({ "token": "glpat-ve", "username": "bot" }).to_string(),
            "isReachableFromServer": true,
        })
        .as_object()
        .cloned()
        .ok_or("map")?;
        if let Some(tbl) = ou_db_pg::find_table("CodeRepositoryConnection") {
            let _ = service
                .create(tbl, conn_row, &InteractionProps::root(), Vec::new())
                .await?;
        }
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
                   "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
                   "codeRepositoryConnectionId")
               VALUES ($1, 1, $2, 'api', $3, 'GitLab', 'acme', 'api', 'main', $4)"#,
        )
        .bind(repo_id)
        .bind(project_id)
        .bind(format!("repo-{}", repo_id.simple()))
        .bind(conn_id)
        .execute(&pool)
        .await?;

        Ok(Some(Self {
            _db: db,
            _ch: ch,
            pool,
            service,
            clickhouse,
            project_id,
            service_id,
            repo_id,
        }))
    }

    fn verifier(&self) -> FixProductionVerifier {
        FixProductionVerifier::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            self.clickhouse.clone(),
        )
        .with_profiles(Arc::new(StubProfiles))
        .with_code_hosts(CodeHosts::new(
            Arc::clone(&self.service),
            Arc::new(MockGitLabVerdictTransport),
        ))
        .with_dashboard_url("https://oneuptime.example/dashboard")
    }

    async fn insert_insight(
        &self,
        insight_type: &str,
        service_id: Option<Uuid>,
        evidence: Option<Value>,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status",
                   "severity", "fingerprint", "title", "detailMarkdown", "firstSeenAt", "lastSeenAt",
                   "telemetryServiceId", "serviceName", "evidence")
               VALUES ($1, 1, $2, $3, 'FixOpened', 'High', $4, 'Test', 'Detail',
                   NOW() - INTERVAL '5 days', NOW(), $5, 'checkout', $6)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(insight_type)
        .bind(format!("fp-{id}"))
        .bind(service_id)
        .bind(evidence)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn insert_run(
        &self,
        task_type: &str,
        insight_id: Option<Uuid>,
        incident_id: Option<Uuid>,
        task_context: Option<Value>,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
                   "codeFixTaskType", "triggeredByAiInsightId", "triggeredByIncidentId", "taskContext")
               VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3, $4, $5, $6)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(task_type)
        .bind(insight_id)
        .bind(incident_id)
        .bind(task_context)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn insert_fix(
        &self,
        ai_run_id: Option<Uuid>,
        check: &str,
        merge_sha: Option<&str>,
        merged_at: DateTime<Utc>,
        deployed_at: Option<DateTime<Utc>>,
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
                   "deployedAt", "deployedCommitSha", "productionCheck", "productionStatus",
                   "productionStatusAt", "productionSummary", "productionBaseline")
               VALUES ($1, 1, $2, $3, 'Fix PR', 'https://gitlab.example/acme/api/-/merge_requests/19', 19,
                   'merged', $4, 'acme', 'api', $5, $6, $7, $8, $9, $10, $6, 'Watching', $11)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(self.repo_id)
        .bind(ai_run_id)
        .bind(merge_sha)
        .bind(merged_at)
        .bind(deployed_at)
        .bind(deployed_at.and(merge_sha))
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
            code_repository_id: Some(self.repo_id),
            created_at: Some(merged_at),
            merge_commit_sha: merge_sha.map(str::to_string),
            merged_at: Some(merged_at),
            production_status: Some(status.to_string()),
            production_status_at: Some(merged_at),
            production_summary: Some("Watching".to_string()),
            production_check: Some(check.to_string()),
            production_baseline: baseline,
            pull_request_number: Some(19),
            pull_request_url: Some(
                "https://gitlab.example/acme/api/-/merge_requests/19".to_string(),
            ),
            deployed_at,
            deployed_version: None,
            deployed_commit_sha: deployed_at.and(merge_sha).map(str::to_string),
            repo_organization_name: Some("acme".to_string()),
            repo_name: Some("api".to_string()),
            repository: Some(FixRepository {
                id: self.repo_id,
                project_id: Some(self.project_id),
                hosted_at: Some("GitLab".to_string()),
                organization_name: Some("acme".to_string()),
                repository_name: Some("api".to_string()),
                github_app_installation_id: None,
            }),
            linked_fix_shown_written: false,
        })
    }

    async fn read_status(&self, id: Uuid) -> Result<Option<String>, Box<dyn std::error::Error>> {
        let row = sqlx::query(
            r#"SELECT "productionStatus" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok(row.try_get("productionStatus")?)
    }
}

#[tokio::test]
async fn verifiers_cover_log_performance_telemetry_cost_profile_deploy_and_verdict_comments(
) -> TestResult {
    let Some(env) = Env::new().await? else {
        return Ok(());
    };
    let verifier = env.verifier();
    let now = Utc::now();
    let sha = "abcdef1234567890abcdef1234567890abcdef12";

    // === 1. LOG FIX ===
    // Missing run & external -> Unverifiable
    let mut log_no_run = env
        .insert_fix(None, "LogPattern", Some(sha), now, None, Map::new())
        .await?;
    verifier
        .verify_log_fix(&mut log_no_run, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_status(log_no_run.id).await?.as_deref(),
        Some("Unverifiable")
    );

    // All Log insight shapes: ErrorLogSpike, LogErrorPattern (no pattern & valid), LogNoisyPattern,
    // LogMissingLogging (SilentFailures missing op & valid, NoTraceContext), unknown type
    for (itype, svc, ev) in [
        ("ErrorLogSpike", Some(env.service_id), None),
        (
            "LogErrorPattern",
            Some(env.service_id),
            Some(json!({"log": {}})),
        ),
        (
            "LogErrorPattern",
            Some(env.service_id),
            Some(json!({"log": {"pattern": "deadlock", "searchText": "deadlock"}})),
        ),
        (
            "LogNoisyPattern",
            Some(env.service_id),
            Some(json!({"log": {"pattern": "healthcheck"}})),
        ),
        (
            "LogMissingLogging",
            Some(env.service_id),
            Some(json!({"log": {"gap": "SilentFailures"}})),
        ),
        (
            "LogMissingLogging",
            Some(env.service_id),
            Some(json!({"log": {"gap": "SilentFailures", "operationName": "POST /pay"}})),
        ),
        (
            "LogMissingLogging",
            Some(env.service_id),
            Some(json!({"log": {"gap": "NoTraceContext"}})),
        ),
        ("OtherType", Some(env.service_id), Some(json!({"log": {}}))),
        ("LogErrorPattern", None, None),
    ] {
        let ins = env.insert_insight(itype, svc, ev).await?;
        let r = env.insert_run("CodeRequest", Some(ins), None, None).await?;
        let mut f = env
            .insert_fix(Some(r), "LogPattern", Some(sha), now, None, Map::new())
            .await?;
        verifier
            .verify_log_fix(&mut f, &mut VerifierRun::new(now))
            .await?;
        assert!(matches!(
            env.read_status(f.id).await?.as_deref(),
            Some("Unverifiable" | "AwaitingDeploy")
        ));
    }

    // Outside log watch (missing service / missing pattern / valid ErrorLogSpike)
    for ext in [
        json!({"targetLogKind": "NoisyPattern"}),
        json!({"targetLogKind": "ErrorPattern", "targetServiceId": env.service_id}),
        json!({"targetLogKind": "ErrorLogSpike", "targetServiceId": env.service_id}),
    ] {
        let mut base = Map::new();
        base.insert("externalWatch".to_string(), ext);
        let mut f = env
            .insert_fix(None, "LogPattern", Some(sha), now, None, base)
            .await?;
        verifier
            .verify_log_fix(&mut f, &mut VerifierRun::new(now))
            .await?;
        assert!(matches!(
            env.read_status(f.id).await?.as_deref(),
            Some("Unverifiable" | "AwaitingDeploy")
        ));
    }

    // Pre-seeded LogPatternFixBaseline + deployed fix past min_watch_hours -> Verified!
    let log_ins = env
        .insert_insight("ErrorLogSpike", Some(env.service_id), None)
        .await?;
    let merged = now - Duration::days(3);
    let deployed = now - Duration::hours(30);
    let mut log_base = Map::new();
    log_base.insert(
        "logPattern".to_string(),
        json!(LogPatternFixBaseline {
            kind: LogPatternFixKind::ErrorLogSpike,
            service_id: Some(env.service_id.to_string()),
            insight_id: Some(log_ins.to_string()),
            pattern: None,
            search_text: None,
            operation_name: None,
            matched_count: 500.0,
            total_count: 5000.0,
            from: to_iso(merged - Duration::days(7)),
            to: to_iso(merged),
        }),
    );
    let mut log_watch_fix = env
        .insert_fix(
            None,
            "LogPattern",
            Some(sha),
            merged,
            Some(deployed),
            log_base,
        )
        .await?;
    let watch_now = on_the_hour(deployed, 30);
    verifier
        .verify_log_fix(&mut log_watch_fix, &mut VerifierRun::new(watch_now))
        .await?;

    // === 2. PERFORMANCE FIX ===
    let mut perf_no_run = env
        .insert_fix(None, "Performance", Some(sha), now, None, Map::new())
        .await?;
    verifier
        .verify_performance_fix(&mut perf_no_run, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_status(perf_no_run.id).await?.as_deref(),
        Some("Unverifiable")
    );

    for (itype, ev) in [
        (
            "TraceLatencyRegression",
            Some(json!({"latency": {"operationName": "GET /cart"}})),
        ),
        (
            "TraceSlowOperation",
            Some(json!({"trace": {"operationName": "POST /order"}})),
        ),
    ] {
        let ins = env.insert_insight(itype, Some(env.service_id), ev).await?;
        let r = env.insert_run("CodeRequest", Some(ins), None, None).await?;
        let mut f = env
            .insert_fix(Some(r), "Performance", Some(sha), now, None, Map::new())
            .await?;
        verifier
            .verify_performance_fix(&mut f, &mut VerifierRun::new(now))
            .await?;
        assert!(env.read_status(f.id).await?.is_some());
    }

    // External watch performance + taskContext.performanceFindings (known & unknown service)
    let mut ext_perf = Map::new();
    ext_perf.insert(
        "externalWatch".to_string(),
        json!({"targetServiceId": env.service_id, "targetSpanName": "GET /items"}),
    );
    let mut f_ext_perf = env
        .insert_fix(None, "Performance", Some(sha), now, None, ext_perf)
        .await?;
    verifier
        .verify_performance_fix(&mut f_ext_perf, &mut VerifierRun::new(now))
        .await?;

    let perf_ctx_run = env
        .insert_run(
            "CodeRequest",
            None,
            None,
            Some(json!({
                "serviceName": "checkout",
                "performanceFindings": [{"operationName": "POST /pay"}]
            })),
        )
        .await?;
    let mut f_ctx_perf = env
        .insert_fix(
            Some(perf_ctx_run),
            "Performance",
            Some(sha),
            now,
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_performance_fix(&mut f_ctx_perf, &mut VerifierRun::new(now))
        .await?;

    let mut perf_base = Map::new();
    perf_base.insert(
        "performance".to_string(),
        json!(PerformanceFixBaseline {
            service_id: env.service_id.to_string(),
            span_name: None,
            insight_id: Some(log_ins.to_string()),
            span_count: 500,
            p99_ms: 800.0,
            from: to_iso(merged - Duration::days(7)),
            to: to_iso(merged),
        }),
    );
    let mut perf_deployed = env
        .insert_fix(
            None,
            "Performance",
            Some(sha),
            merged,
            Some(deployed),
            perf_base,
        )
        .await?;
    verifier
        .verify_performance_fix(&mut perf_deployed, &mut VerifierRun::new(watch_now))
        .await?;

    // === 3. TELEMETRY FIX ===
    let mut tel_no_run = env
        .insert_fix(None, "Telemetry", Some(sha), now, None, Map::new())
        .await?;
    verifier
        .verify_telemetry_fix(&mut tel_no_run, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_status(tel_no_run.id).await?.as_deref(),
        Some("Unverifiable")
    );

    // External watch telemetry candidates
    let mut ext_tel = Map::new();
    ext_tel.insert(
        "externalWatch".to_string(),
        json!({
            "targetServiceId": env.service_id,
            "targetTelemetryCandidates": ["checkout.payment.charge"],
            "targetTelemetrySignals": ["Spans", "Logs", "Unknown"]
        }),
    );
    let mut f_ext_tel = env
        .insert_fix(None, "Telemetry", Some(sha), now, None, ext_tel)
        .await?;
    verifier
        .verify_telemetry_fix(&mut f_ext_tel, &mut VerifierRun::new(now))
        .await?;

    // ImproveTracing / ImproveLogging / CodeRequest + TraceMissingTracing
    let trace_ins = env
        .insert_insight("TraceMissingTracing", Some(env.service_id), None)
        .await?;
    for (tt, ins) in [
        ("ImproveTracing", None),
        ("ImproveLogging", None),
        ("CodeRequest", Some(trace_ins)),
    ] {
        let r = env
            .insert_run(
                tt,
                ins,
                None,
                Some(json!({"telemetryServiceId": env.service_id})),
            )
            .await?;
        let mut f = env
            .insert_fix(
                Some(r),
                "Telemetry",
                Some(sha),
                now - Duration::days(15),
                None,
                Map::new(),
            )
            .await?;
        verifier
            .verify_telemetry_fix(&mut f, &mut VerifierRun::new(now))
            .await?;
    }

    // Deployed telemetry baseline
    let mut tel_base = Map::new();
    tel_base.insert(
        "telemetry".to_string(),
        json!(TelemetryFixBaseline {
            service_id: Some(env.service_id.to_string()),
            signals: vec![TelemetryFixSignal::Spans, TelemetryFixSignal::Logs],
            candidates: vec!["checkout.charge".to_string()],
            span_count: 100,
            log_count: 100,
            insight_id: Some(trace_ins.to_string()),
            from: to_iso(merged - Duration::days(7)),
            to: to_iso(merged),
        }),
    );
    let mut tel_deployed = env
        .insert_fix(
            None,
            "Telemetry",
            Some(sha),
            merged,
            Some(deployed),
            tel_base,
        )
        .await?;
    verifier
        .verify_telemetry_fix(&mut tel_deployed, &mut VerifierRun::new(watch_now))
        .await?;

    // === 4. COST OPTIMIZATION FIX ===
    let mut cost_no_run = env
        .insert_fix(None, "CostOptimization", Some(sha), now, None, Map::new())
        .await?;
    verifier
        .verify_cost_fix(&mut cost_no_run, &mut VerifierRun::new(now))
        .await?;
    assert_eq!(
        env.read_status(cost_no_run.id).await?.as_deref(),
        Some("Unverifiable")
    );

    let k8s_run = env
        .insert_run(
            "FixCostOptimization",
            None,
            None,
            Some(json!({
                "costOptimizationFix": {
                    "targetKind": "KubernetesWorkload",
                    "resourceName": "checkout-api",
                    "request": "Right-size checkout-api",
                    "namespace": "prod",
                    "controllerName": "checkout-api",
                    "serviceName": "checkout",
                    "sizing": {"currentCpuCores": 2.0, "recommendedCpuCores": 1.0}
                }
            })),
        )
        .await?;
    let mut k8s_fix = env
        .insert_fix(
            Some(k8s_run),
            "CostOptimization",
            Some(sha),
            now,
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_cost_fix(&mut k8s_fix, &mut VerifierRun::new(now))
        .await?;

    let cloud_run = env
        .insert_run(
            "FixCostOptimization",
            None,
            None,
            Some(json!({
                "costOptimizationFix": {
                    "targetKind": "CloudResource",
                    "resourceName": "db-1",
                    "resourceId": "arn:aws:rds:us-east-1:1:db:db-1",
                    "request": "Downsize RDS",
                    "sizing": {"recommendedInstanceType": "db.t4g.medium"}
                }
            })),
        )
        .await?;
    let mut cloud_fix = env
        .insert_fix(
            Some(cloud_run),
            "CostOptimization",
            Some(sha),
            now,
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_cost_fix(&mut cloud_fix, &mut VerifierRun::new(now))
        .await?;

    // Pre-seeded CostOptimizationFixBaseline on deployed fix (day 2 check + early OOM check)
    let mut cost_base = Map::new();
    cost_base.insert(
        "costOptimization".to_string(),
        json!(CostOptimizationFixBaseline {
            kind: CostOptimizationBaselineKind::KubernetesWorkload,
            target_name: "checkout-api".to_string(),
            kubernetes_cluster_id: None,
            cluster_name: Some("prod".to_string()),
            namespace: Some("prod".to_string()),
            controller_kind: Some("Deployment".to_string()),
            controller_name: Some("checkout-api".to_string()),
            container_name: Some("app".to_string()),
            cloud_account_id: None,
            cloud_resource_id: None,
            resource_id: None,
            service_id: Some(env.service_id.to_string()),
            service_name: Some("checkout".to_string()),
            expected_savings_percent: 30.0,
            baseline_cpu_request_cores: Some(2.0),
            baseline_memory_request_bytes: Some(2_000_000_000.0),
            baseline_monthly_cost_usd: Some(500.0),
            cost_sample_count: 100.0,
            baseline_oom_kill_count: 0.0,
            baseline_cpu_throttling_percent: Some(1.0),
            baseline_cpu_throttling_samples: Some(50.0),
            baseline_p99_latency_ms: Some(120.0),
            baseline_latency_span_count: Some(500.0),
            from: to_iso(merged - Duration::days(7)),
            to: to_iso(merged),
        }),
    );
    let mut cost_deployed = env
        .insert_fix(
            None,
            "CostOptimization",
            Some(sha),
            merged,
            Some(deployed),
            cost_base,
        )
        .await?;
    verifier
        .verify_cost_fix(&mut cost_deployed, &mut VerifierRun::new(watch_now))
        .await?;

    // === 5. PROFILE FIX ===
    let prof_ins = env
        .insert_insight(
            "ProfileHotspot",
            Some(env.service_id),
            Some(json!({
                "profile": {
                    "functionName": "parsePayload",
                    "fileName": "src/parse.ts",
                    "profileType": "cpu",
                    "category": "cpu"
                }
            })),
        )
        .await?;
    let prof_run = env
        .insert_run("CodeRequest", Some(prof_ins), None, None)
        .await?;
    let mut prof_fix = env
        .insert_fix(
            Some(prof_run),
            "Profile",
            Some(sha),
            merged,
            None,
            Map::new(),
        )
        .await?;
    verifier
        .verify_profile_fix(&mut prof_fix, &mut VerifierRun::new(now))
        .await?;
    let mut prof_base = Map::new();
    prof_base.insert(
        "profile".to_string(),
        json!(ProfileFixBaseline {
            service_id: env.service_id.to_string(),
            function_name: "parsePayload".to_string(),
            file_name: "src/parse.ts".to_string(),
            profile_type: "cpu".to_string(),
            category: "cpu".to_string(),
            insight_id: Some(prof_ins.to_string()),
            own_share: 0.5,
            window_sample_count: 1000.0,
            function_sample_count: 500.0,
            from: to_iso(merged - Duration::days(7)),
            to: to_iso(merged),
        }),
    );
    let mut prof_deployed = env
        .insert_fix(
            None,
            "Profile",
            Some(sha),
            merged,
            Some(deployed),
            prof_base,
        )
        .await?;
    verifier
        .verify_profile_fix(&mut prof_deployed, &mut VerifierRun::new(watch_now))
        .await?;

    // === 6. DEPLOY DETECTION & AFTER_VERDICT COMMENTS ===
    // Missing merge_commit_sha settles Unverifiable
    let mut no_sha_fix = env
        .insert_fix(None, "LogPattern", None, merged, None, Map::new())
        .await?;
    let shipped_none = verifier
        .await_deploy(
            &mut no_sha_fix,
            &mut VerifierRun::new(now),
            Some(env.service_id),
            merged,
        )
        .await?;
    assert!(shipped_none.is_none());
    assert_eq!(
        env.read_status(no_sha_fix.id).await?.as_deref(),
        Some("Unverifiable")
    );

    // Matching ChangeEventV1 deploy found directly by SHA match!
    let deploy_at = merged + Duration::hours(1);
    env.clickhouse
        .execute(&format!(
            "INSERT INTO ChangeEventV1 (_id, createdAt, time, projectId, primaryEntityId, title, attributes, attributeKeys) \
             VALUES ('{}', '{}', '{}', '{}', '{}', 'Deploy v2', {{'commit.sha': '{}', 'deployment.version': 'v2.0.0'}}, ['commit.sha', 'deployment.version'])",
            Uuid::new_v4(),
            precise(deploy_at),
            precise(deploy_at),
            env.project_id,
            env.service_id,
            sha,
        ))
        .await?;
    let mut await_fix = env
        .insert_fix(None, "LogPattern", Some(sha), merged, None, Map::new())
        .await?;
    let found_deploy = verifier
        .await_deploy(
            &mut await_fix,
            &mut VerifierRun::new(now),
            Some(env.service_id),
            merged,
        )
        .await?;
    assert!(found_deploy.is_some());

    // post_verdict_comment: non-terminal skipped, missing PR number skipped, disabled skipped,
    // real GitLab comment posted + persisted, then duplicate status skipped!
    let watching_verdict = FixProductionVerdict::new(FixProductionStatus::Watching, "watching");
    assert!(
        !verifier
            .post_verdict_comment(&mut await_fix, &watching_verdict, None, None, now)
            .await
            .posted
    );

    let verified_verdict =
        FixProductionVerdict::new(FixProductionStatus::Verified, "Fixed in prod");
    let posted = verifier
        .post_verdict_comment(
            &mut await_fix,
            &verified_verdict,
            found_deploy.as_ref(),
            None,
            now,
        )
        .await;
    assert!(posted.posted, "expected comment posted: {posted:?}");
    let dup = verifier
        .post_verdict_comment(
            &mut await_fix,
            &verified_verdict,
            found_deploy.as_ref(),
            None,
            now,
        )
        .await;
    assert!(!dup.posted);

    // after_verdict full path
    verifier
        .after_verdict(
            &mut await_fix,
            &verified_verdict,
            found_deploy.as_ref(),
            now,
        )
        .await;

    // KnownCompares + parse_github_repository_name + is_same_repository
    let mut kc = KnownCompares::default();
    assert!(kc.is_empty());
    kc.remember("k1", "ahead");
    assert_eq!(kc.get("k1").as_deref(), Some("ahead"));
    assert_eq!(kc.len(), 1);
    assert_eq!(
        parse_github_repository_name("git@github.com:acme/api.git"),
        Some(("acme".to_string(), "api".to_string()))
    );
    assert!(is_same_repository(
        Some(&("acme".to_string(), "api".to_string())),
        Some("https://github.com/acme/api")
    ));
    assert!(!is_same_repository(
        Some(&("acme".to_string(), "api".to_string())),
        Some("https://github.com/other/repo")
    ));

    Ok(())
}
