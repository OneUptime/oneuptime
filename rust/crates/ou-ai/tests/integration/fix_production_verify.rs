//! `AIAgent:VerifyFixesInProduction` (Node's `FixProductionVerifier`) over OneUptime's tables on
//! live PostgreSQL and ClickHouse, with a GitHub on this machine: a merged fix is watched from
//! its merge, its deploy found among the recorded changes - by its own commit, or a later one
//! GitHub says is ahead of it - and what it was for watched there. Each test checks what was
//! written to the fix's row, its exception and its insight, the lessons its repository keeps,
//! what GitHub was asked, and what was announced - never a date the check stamped alone.

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use ou_ai::code_fix::fix_production::verifier::{FixProductionVerifier, VerifyReport};
use ou_ai::code_fix::fix_pull_request_read::{
    FixPullRequestRead, FixPullRequestReads, FixPullRequestRow, RunTaskTypes,
};
use ou_ai::code_fix::lessons::capture::LessonCapture;
use ou_ai::code_fix::lessons::model::{LessonCategory, LessonSource};
use ou_ai::code_fix::lessons::store::LessonStore;
use ou_ai::code_task::telemetry::{LogLine, LogSearch, TelemetryReads, TraceSpan};
use ou_ai::store::{AiPipelineStore, AiRunRecord, PgAiPipelinesStore};
use ou_ai::{ClosedLoopEventNotification, ClosedLoopEventPublisher, GitHubApp};
use ou_cache::LocalCacheBackend;
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_model_hooks::telemetry_exception::TelemetryExceptionHooks;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The installation the test project is bound to.
const INSTALLATION: &str = "4242";

/// The commit a fix merged as.
const FIX_SHA: &str = "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b";

/// A later commit, which GitHub says is ahead of the fix.
const LATER_SHA: &str = "ffeeddccbbaa99887766554433221100ffeeddcc";

/// A commit GitHub says is behind the fix.
const EARLIER_SHA: &str = "0011223344556677889900aabbccddeeff001122";

/// The tables the checks read.
const CLICKHOUSE_TABLES: [&str; 10] = [
    "ChangeEventV1",
    "ExceptionItemV3",
    "SpanItemV3",
    "LogItemV3",
    "SloHistory",
    "MetricItemV3",
    "KubernetesCostAllocationV1",
    "CloudCostV1",
    "RumSessionV1",
    "RumProductAnalyticsEventV1",
];

fn precise(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

fn to_the_second(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// One request GitHub was sent.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    authorization: String,
    body: Value,
}

fn answer(status: u16, body: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(body),
    )
        .into_response()
}

/// A GitHub that answers installation tokens and compares, and keeps every request.
#[derive(Clone, Default)]
struct FakeGitHub {
    seen: Arc<Mutex<Vec<Seen>>>,
    /// Whether its repository is public.
    public: bool,
}

impl FakeGitHub {
    /// The comments written on pull requests: where, and what.
    fn comments(&self) -> Vec<(String, Value)> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.method == "POST" && seen.path.ends_with("/comments"))
            .map(|seen| (seen.path.clone(), seen.body.clone()))
            .collect()
    }

    /// The repository's visibility, and the comment its fix pull request takes.
    fn conversation(&self, method: &Method, path: &str) -> Option<Response> {
        match (method.as_str(), path) {
            ("GET", "/repos/acme/api") => Some(answer(
                200,
                json!({
                    "private": !self.public,
                    "visibility": if self.public { "public" } else { "private" },
                }),
            )),
            ("POST", "/repos/acme/api/issues/41/comments") => Some(answer(
                201,
                json!({
                    "id": 9001,
                    "html_url": "https://github.com/acme/api/pull/41#issuecomment-9001",
                }),
            )),
            _ => None,
        }
    }

    fn compares(&self) -> Vec<String> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.path.contains("/compare/"))
            .map(|seen| seen.path.clone())
            .collect()
    }

    /// How each compare was asked: its method and its token.
    fn compare_calls(&self) -> Vec<(String, String)> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.path.contains("/compare/"))
            .map(|seen| (seen.method.clone(), seen.authorization.clone()))
            .collect()
    }

    fn tokens(&self) -> Vec<Value> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.path.starts_with("/app/installations/"))
            .map(|seen| seen.body.clone())
            .collect()
    }

    fn answer(method: &Method, path: &str) -> Response {
        let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        match (method.as_str(), segments.as_slice()) {
            ("POST", ["app", "installations", installation, "access_tokens"]) => {
                answer(201, json!({ "token": format!("ghs-{installation}") }))
            }
            // The diffs of the telemetry improvements' pull requests.
            ("GET", ["repos", "acme", "api", "pulls", "41", "files"]) => answer(
                200,
                json!([{
                    "filename": "src/pay.ts",
                    "status": "modified",
                    "patch": "@@ -1,2 +1,5 @@\n+  return tracer.startActiveSpan(\"checkout.pay\", (span) => {\n+    span.setAttribute(\"order.id\", order.id);\n+    return fetch(\"GET /orders\");\n   });",
                }]),
            ),
            ("GET", ["repos", "acme", "api", "pulls", "42", "files"]) => answer(
                200,
                json!([{ "filename": "src/orders.ts", "patch": "+  return fetch(\"GET /orders\");" }]),
            ),
            ("GET", ["repos", "acme", "api", "compare", range]) => match range.split_once("...") {
                Some((FIX_SHA, LATER_SHA)) => answer(200, json!({ "status": "ahead" })),
                Some((FIX_SHA, EARLIER_SHA)) => answer(200, json!({ "status": "behind" })),
                _ => answer(404, json!({ "message": "Not Found" })),
            },
            _ => answer(404, json!({ "message": "Not Found" })),
        }
    }

    async fn serve(&self) -> Result<GitHubApp, Box<dyn std::error::Error>> {
        async fn github(
            State(mock): State<FakeGitHub>,
            method: Method,
            uri: Uri,
            headers: HeaderMap,
            body: Bytes,
        ) -> Response {
            mock.seen.lock().push(Seen {
                method: method.to_string(),
                path: uri.path().to_string(),
                authorization: headers
                    .get("authorization")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_string(),
                body: serde_json::from_slice(&body).unwrap_or(Value::Null),
            });
            mock.conversation(&method, uri.path())
                .unwrap_or_else(|| FakeGitHub::answer(&method, uri.path()))
        }
        let router = Router::new().fallback(github).with_state(self.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
            .map_err(|_| "could not make an RSA key")?;
        let der: aws_lc_rs::encoding::Pkcs8V1Der<'static> =
            aws_lc_rs::encoding::AsDer::as_der(&key).map_err(|_| "could not encode the key")?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            base64::engine::general_purpose::STANDARD.encode(der.as_ref())
        );
        Ok(GitHubApp::new("10001", pem).with_api_base(format!("http://{address}")))
    }
}

/// What was announced to the agents following the project.
#[derive(Debug, Default)]
struct Announced {
    events: Mutex<Vec<ClosedLoopEventNotification>>,
}

#[async_trait]
impl ClosedLoopEventPublisher for Announced {
    async fn publish(&self, event: ClosedLoopEventNotification) {
        self.events.lock().push(event);
    }
}

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    _ch: ou_testkit::TestClickHouseDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    store: PgAiPipelinesStore,
    clickhouse: ClickHouseClient,
    project_id: Uuid,
    service_id: Uuid,
    repository_id: Uuid,
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let Some((ch, clickhouse)) =
        ou_db_ch::testing::fresh_clickhouse_tables(&CLICKHOUSE_TABLES).await?
    else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId")
           VALUES ($1, 1, 'Acme', $2, $3)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .bind(INSTALLATION)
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
               "repositoryHostedAt", "organizationName", "repositoryName",
               "gitHubAppInstallationId", "mainBranchName")
           VALUES ($1, 1, $2, 'api', $3, 'GitHub', 'acme', 'api', $4, 'main')"#,
    )
    .bind(repository_id)
    .bind(project_id)
    .bind(format!("api-{repository_id}"))
    .bind(INSTALLATION)
    .execute(&pool)
    .await?;
    let mut hooks = PgHookRegistry::new();
    let of_exceptions = Arc::new(TelemetryExceptionHooks::new(None));
    hooks.register("TelemetryException", of_exceptions)?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ["fix", "production", "verify"].join("-"),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let store = PgAiPipelinesStore::with_service(pool.clone(), Arc::clone(&service));
    Ok(Some(Harness {
        _db: db,
        _ch: ch,
        pool,
        service,
        store,
        clickhouse,
        project_id,
        service_id,
        repository_id,
    }))
}

/// A fix's row, as the checks left it.
#[derive(Debug)]
struct FixRow {
    production_check: Option<String>,
    production_status: Option<String>,
    production_summary: Option<String>,
    production_status_at: Option<DateTime<Utc>>,
    deployed_at: Option<DateTime<Utc>>,
    deployed_version: Option<String>,
    deployed_commit_sha: Option<String>,
    merge_commit_sha: Option<String>,
    baseline: Option<Value>,
}

impl Harness {
    fn verifier(&self) -> FixProductionVerifier {
        FixProductionVerifier::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            self.clickhouse.clone(),
        )
    }

    async fn verify(
        &self,
        verifier: &FixProductionVerifier,
    ) -> Result<VerifyReport, Box<dyn std::error::Error>> {
        Ok(verifier.verify_all(&|| false).await?)
    }

    /// An exception of the checkout service, resolved as a merged fix leaves it.
    async fn exception(&self, fingerprint: &str) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
                   "message", "exceptionType", "fingerprint", "occuranceCount", "firstSeenAt",
                   "lastSeenAt", "isResolved", "markedAsResolvedAt")
               VALUES ($1, 1, $2, $3, 'card declined', 'TypeError', $4, 30, NOW() - INTERVAL '30 days',
                   NOW(), TRUE, NOW())"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(self.service_id)
        .bind(fingerprint)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// An insight of the project, of `insight_type`.
    async fn insight(
        &self,
        insight_type: &str,
        evidence: Value,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status",
                   "severity", "fingerprint", "title", "detailMarkdown", "firstSeenAt", "lastSeenAt",
                   "telemetryServiceId", "serviceName", "evidence")
               VALUES ($1, 1, $2, $3, 'FixOpened', 'High', $4, 'An insight', 'What it found.',
                   NOW() - INTERVAL '10 days', NOW(), $5, 'checkout', $6)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(insight_type)
        .bind(format!("insight:{id}"))
        .bind(self.service_id)
        .bind(evidence)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A code fix of `task_type` that ended, triggered by `exception_id` and `insight_id`.
    async fn run(
        &self,
        task_type: &str,
        exception_id: Option<Uuid>,
        insight_id: Option<Uuid>,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        let mut run = AiRunRecord::new(
            id.to_string(),
            self.project_id.to_string(),
            "CodeFix",
            "Completed",
        );
        run.code_fix_task_type = Some(task_type.to_string());
        run.triggered_by_telemetry_exception_id = exception_id.map(|id| id.to_string());
        run.triggered_by_ai_insight_id = insight_id.map(|id| id.to_string());
        self.store.create_run(run).await?;
        Ok(id)
    }

    /// A fix pull request of run `run_id` that merged as [`FIX_SHA`] `merged_ago` ago and
    /// whose watch started then, with `check`.
    async fn merged_fix(
        &self,
        run_id: Option<Uuid>,
        merged_ago: Duration,
        check: Option<&str>,
        merge_commit_sha: Option<&str>,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        let merged_at = Utc::now() - merged_ago;
        sqlx::query(
            r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
                   "title", "pullRequestUrl", "pullRequestNumber", "pullRequestState", "aiRunId",
                   "repoOrganizationName", "repoName", "mergeCommitSha", "mergedAt",
                   "productionCheck", "productionStatus", "productionStatusAt", "productionSummary")
               VALUES ($1, 1, $2, $3, 'Fix the checkout', 'https://github.com/acme/api/pull/41', 41,
                   'merged', $4, 'acme', 'api', $5, $6, $7, 'AwaitingDeploy', $6,
                   'Merged. Waiting for a recorded deploy of the service that contains the fix.')"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(self.repository_id)
        .bind(run_id)
        .bind(merge_commit_sha)
        .bind(merged_at)
        .bind(check)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// An open pull request of run `run_id`, as the sweep reads one.
    async fn open_fix(
        &self,
        run_id: Uuid,
    ) -> Result<FixPullRequestRow, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
                   "title", "pullRequestNumber", "pullRequestState", "aiRunId")
               VALUES ($1, 1, $2, $3, 'Fix', 7, 'open', $4)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(self.repository_id)
        .bind(run_id)
        .execute(&self.pool)
        .await?;
        Ok(FixPullRequestRow {
            id,
            project_id: self.project_id,
            ai_run_id: Some(run_id),
            number: Some(7),
            ci_status: None,
        })
    }

    async fn fix_row(&self, id: Uuid) -> Result<FixRow, Box<dyn std::error::Error>> {
        let row = sqlx::query(
            r#"SELECT "productionCheck", "productionStatus", "productionSummary", "productionStatusAt",
                      "deployedAt", "deployedVersion", "deployedCommitSha", "mergeCommitSha",
                      "productionBaseline"
               FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok(FixRow {
            production_check: row.try_get("productionCheck")?,
            production_status: row.try_get("productionStatus")?,
            production_summary: row.try_get("productionSummary")?,
            production_status_at: row.try_get("productionStatusAt")?,
            deployed_at: row.try_get("deployedAt")?,
            deployed_version: row.try_get("deployedVersion")?,
            deployed_commit_sha: row.try_get("deployedCommitSha")?,
            merge_commit_sha: row.try_get("mergeCommitSha")?,
            baseline: row.try_get("productionBaseline")?,
        })
    }

    async fn exception_state(
        &self,
        id: Uuid,
    ) -> Result<(bool, Option<DateTime<Utc>>), Box<dyn std::error::Error>> {
        let row = sqlx::query(
            r#"SELECT "isResolved", "regressedAt" FROM "TelemetryException" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok((row.try_get("isResolved")?, row.try_get("regressedAt")?))
    }

    async fn insight_status(&self, id: Uuid) -> Result<String, Box<dyn std::error::Error>> {
        Ok(
            sqlx::query_scalar(r#"SELECT "status" FROM "AIInsight" WHERE "_id" = $1"#)
                .bind(id)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// A deploy recorded at `at`, of `service_id` (none: the whole project), with `attributes`.
    async fn change(
        &self,
        at: DateTime<Utc>,
        service_id: Option<Uuid>,
        attributes: Value,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let row = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": self.project_id.to_string(),
            "primaryEntityId": service_id.map(|id| id.to_string()),
            "primaryEntityType": service_id.map(|_| "OpenTelemetry"),
            "time": precise(at),
            "eventType": "deployment",
            "title": "Deploy",
            "attributes": attributes,
            "retentionDate": to_the_second(at + Duration::days(365)),
            "createdAt": to_the_second(at),
        });
        self.clickhouse
            .insert_json_each_row_bytes("ChangeEventV1Local", format!("{row}\n").as_bytes())
            .await?;
        Ok(())
    }

    /// One occurrence of `fingerprint` at each of `times`, of the checkout service.
    async fn occurrences(
        &self,
        fingerprint: &str,
        times: &[DateTime<Utc>],
    ) -> Result<(), Box<dyn std::error::Error>> {
        let lines: String = times
            .iter()
            .map(|time| {
                format!(
                    "{}\n",
                    json!({
                        "_id": Uuid::new_v4().to_string(),
                        "projectId": self.project_id.to_string(),
                        "primaryEntityId": self.service_id.to_string(),
                        "primaryEntityType": "OpenTelemetry",
                        "time": precise(*time),
                        "timeUnixNano": time.timestamp_nanos_opt().unwrap_or_default(),
                        "exceptionType": "TypeError",
                        "fingerprint": fingerprint,
                        "duplicateOf": "",
                        "retentionDate": to_the_second(*time + Duration::days(30)),
                        "createdAt": to_the_second(*time),
                    })
                )
            })
            .collect();
        self.clickhouse
            .insert_json_each_row_bytes("ExceptionItemV3Local", lines.as_bytes())
            .await?;
        Ok(())
    }

    /// `count` spans of the checkout service's `name` from `at`, the first `errors` failed.
    async fn spans(
        &self,
        name: &str,
        at: DateTime<Utc>,
        count: i64,
        errors: i64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.spans_lasting(name, at, count, errors, 20).await
    }

    /// `count` spans of the checkout service named `name`, a second apart from `at`, the first
    /// `errors` of them failed, each lasting `milliseconds`.
    async fn spans_lasting(
        &self,
        name: &str,
        at: DateTime<Utc>,
        count: i64,
        errors: i64,
        milliseconds: i64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let lines: String = (0..count)
            .map(|index| {
                let start = at + Duration::seconds(index);
                let nanos = start.timestamp_nanos_opt().unwrap_or_default();
                format!(
                    "{}\n",
                    json!({
                        "_id": Uuid::new_v4().to_string(),
                        "projectId": self.project_id.to_string(),
                        "primaryEntityId": self.service_id.to_string(),
                        "primaryEntityType": "OpenTelemetry",
                        "startTime": precise(start),
                        "endTime": precise(start + Duration::milliseconds(milliseconds)),
                        "startTimeUnixNano": nanos,
                        "endTimeUnixNano": nanos + milliseconds * 1_000_000,
                        "durationUnixNano": milliseconds * 1_000_000,
                        "traceId": Uuid::new_v4().simple().to_string(),
                        "spanId": format!("{index:016x}"),
                        "statusCode": if index < errors { 2 } else { 1 },
                        "name": name,
                        "kind": "SPAN_KIND_SERVER",
                        "isRootSpan": true,
                        "attributes": {},
                        "retentionDate": to_the_second(start + Duration::days(30)),
                        "createdAt": to_the_second(start),
                    })
                )
            })
            .collect();
        self.clickhouse
            .insert_json_each_row_bytes("SpanItemV3Local", lines.as_bytes())
            .await?;
        Ok(())
    }
}

/// `n` times evenly spread over the `days` before `end`.
fn spread(end: DateTime<Utc>, days: i64, n: i64) -> Vec<DateTime<Utc>> {
    let step = Duration::days(days).num_seconds() / (n + 1);
    (1..=n)
        .map(|index| end - Duration::seconds(step * index))
        .collect()
}

#[tokio::test]
async fn a_merged_fix_is_watched_from_its_merge_only_with_a_check_this_server_runs() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let exception_id = h.exception("fp-merge").await?;
    let reads = FixPullRequestReads::new(h.pool.clone(), Arc::clone(&h.service));
    let mut task_types = RunTaskTypes::new();
    let merged = |sha: &str| FixPullRequestRead {
        state: PullRequestState::Merged,
        merge_commit_sha: Some(sha.to_string()),
        merged_at: Some(Utc::now() - Duration::minutes(3)),
        ci: None,
        label: "acme/api#7".to_string(),
    };

    // An exception's fix: watched from its merge, waiting for the deploy that ships it.
    let exception_fix = h
        .open_fix(h.run("FixException", Some(exception_id), None).await?)
        .await?;
    reads
        .record(&exception_fix, merged(FIX_SHA), None, &mut task_types)
        .await?;
    let row = h.fix_row(exception_fix.id).await?;
    assert_eq!(row.merge_commit_sha.as_deref(), Some(FIX_SHA));
    assert_eq!(row.production_check.as_deref(), Some("Exception"));
    assert_eq!(row.production_status.as_deref(), Some("AwaitingDeploy"));
    assert_eq!(
        row.production_summary.as_deref(),
        Some("Merged. Waiting for a recorded deploy of the service that contains the fix.")
    );
    assert!(row.production_status_at.is_some());

    // A request in Code asked from an exception insight: its insight's check.
    let insight_id = h.insight("ExceptionSpike", json!({})).await?;
    let insight_fix = h
        .open_fix(h.run("CodeRequest", None, Some(insight_id)).await?)
        .await?;
    reads
        .record(&insight_fix, merged(FIX_SHA), None, &mut task_types)
        .await?;
    assert_eq!(
        h.fix_row(insight_fix.id)
            .await?
            .production_status
            .as_deref(),
        Some("AwaitingDeploy")
    );

    // An investigation's fix: watched for its incident's recurrence.
    let incident_fix = h
        .open_fix(h.run("FixFromIncident", None, None).await?)
        .await?;
    reads
        .record(&incident_fix, merged(FIX_SHA), None, &mut task_types)
        .await?;
    let row = h.fix_row(incident_fix.id).await?;
    assert_eq!(
        (
            row.production_check.as_deref(),
            row.production_status.as_deref()
        ),
        (Some("Recurrence"), Some("AwaitingDeploy"))
    );

    // An LLM quality fix: watched for its LLM quality metrics & latency guardrail.
    let llm_fix = h
        .open_fix(h.run("FixLlmQuality", None, None).await?)
        .await?;
    reads
        .record(&llm_fix, merged(FIX_SHA), None, &mut task_types)
        .await?;
    let row = h.fix_row(llm_fix.id).await?;
    assert_eq!(
        (
            row.production_check.as_deref(),
            row.production_status.as_deref()
        ),
        (Some("LlmQuality"), Some("AwaitingDeploy"))
    );

    // A regression test changes nothing production shows; a bare CodeRequest with no
    // Data Security issue, insight, follow-up or exception is not watched either.
    for task_type in ["WriteRegressionTest", "CodeRequest"] {
        let fix = h.open_fix(h.run(task_type, None, None).await?).await?;
        reads
            .record(&fix, merged(FIX_SHA), None, &mut task_types)
            .await?;
        let row = h.fix_row(fix.id).await?;
        assert_eq!(
            row.merge_commit_sha.as_deref(),
            Some(FIX_SHA),
            "{task_type}"
        );
        assert_eq!(
            (
                row.production_check,
                row.production_status,
                row.production_summary
            ),
            (None, None, None),
            "{task_type}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_deploy_of_the_fixs_commit_ships_it_and_an_occurrence_since_reopens_its_exception(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let exception_id = h.exception("fp-regressed").await?;
    let run_id = h.run("FixException", Some(exception_id), None).await?;
    let fix_id = h
        .merged_fix(Some(run_id), merged_ago, Some("Exception"), Some(FIX_SHA))
        .await?;
    // Before the merge: 21 occurrences in its week. A deploy of the service with the fix's own
    // commit an hour after the merge; one occurrence a day later.
    h.occurrences("fp-regressed", &spread(merged_at, 7, 21))
        .await?;
    let deployed_at = merged_at + Duration::hours(1);
    h.change(
        deployed_at,
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;
    h.occurrences("fp-regressed", &[deployed_at + Duration::days(1)])
        .await?;

    let announced = Arc::new(Announced::default());
    let verifier = h.verifier().with_publisher(Some(
        Arc::clone(&announced) as Arc<dyn ClosedLoopEventPublisher>
    ));
    let report = h.verify(&verifier).await?;
    assert_eq!(
        (report.due, report.checked, report.failed),
        (1, 1, 0),
        "{report:?}"
    );

    let row = h.fix_row(fix_id).await?;
    assert_eq!(row.production_status.as_deref(), Some("Regressed"));
    assert_eq!(
        row.production_summary.as_deref(),
        Some("The exception happened once after version 2.3.2 shipped the fix, so the fix did not stop it.")
    );
    assert_eq!(row.deployed_version.as_deref(), Some("2.3.2"));
    assert_eq!(row.deployed_commit_sha.as_deref(), Some(FIX_SHA));
    let deployed = row.deployed_at.ok_or("no deploy recorded")?;
    assert!(
        (deployed - deployed_at).num_milliseconds().abs() < 1000,
        "{deployed}"
    );
    // The fix that did not hold is the exception coming back.
    let (is_resolved, regressed_at) = h.exception_state(exception_id).await?;
    assert!(!is_resolved);
    assert!(regressed_at.is_some());
    let activity: Vec<String> = sqlx::query_scalar(
        r#"SELECT "activityType" FROM "TelemetryExceptionActivity"
           WHERE "telemetryExceptionId" = $1"#,
    )
    .bind(exception_id)
    .fetch_all(&h.pool)
    .await?;
    assert_eq!(activity, ["Regressed"]);
    // Announced to the agents following the project.
    let events = announced.events.lock();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, "fix.regressed");
    assert_eq!(events[0].project_id, h.project_id.to_string());
    assert_eq!(events[0].pull_request_number, Some(41));
    assert_eq!(
        events[0].details.get("pullRequestRecordId"),
        Some(&json!(fix_id.to_string()))
    );
    assert_eq!(
        events[0].details.get("deployedVersion"),
        Some(&json!("2.3.2"))
    );
    Ok(())
}

#[tokio::test]
async fn a_frequent_exception_quiet_long_enough_is_fixed_and_resolves_its_insight() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let exception_id = h.exception("fp-fixed").await?;
    sqlx::query(r#"UPDATE "TelemetryException" SET "isResolved" = FALSE WHERE "_id" = $1"#)
        .bind(exception_id)
        .execute(&h.pool)
        .await?;
    let insight_id = h.insight("NewException", json!({})).await?;
    let run_id = h
        .run("FixException", Some(exception_id), Some(insight_id))
        .await?;
    let fix_id = h
        .merged_fix(Some(run_id), merged_ago, Some("Exception"), Some(FIX_SHA))
        .await?;
    h.occurrences("fp-fixed", &spread(merged_at, 7, 70)).await?;
    // Deployed by a commit, no version, a project-wide change; another repository's deploy and
    // OneUptime's own change before it are not the fix's.
    let deployed_at = merged_at + Duration::hours(2);
    h.change(
        merged_at + Duration::minutes(10),
        None,
        json!({ "vcs.ref.head.revision": FIX_SHA, "vcs.repository.url.full": "https://github.com/acme/web" }),
    )
    .await?;
    h.change(
        merged_at + Duration::minutes(20),
        Some(h.service_id),
        json!({ "commit": FIX_SHA, "oneuptime.change.source": "oneuptime-ai" }),
    )
    .await?;
    h.change(
        deployed_at,
        None,
        json!({ "git.sha": FIX_SHA, "repository": "acme/api" }),
    )
    .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!(report.checked, 1, "{report:?}");
    let row = h.fix_row(fix_id).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Verified"),
        "{row:?}"
    );
    let summary = row.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with("No occurrence in the ")
            && summary.contains(" since commit 1a2b3c4 shipped the fix; before the fix it happened 70 times in 7 days."),
        "{summary}"
    );
    let deployed = row.deployed_at.ok_or("no deploy recorded")?;
    assert!((deployed - deployed_at).num_milliseconds().abs() < 1000);
    assert_eq!(row.deployed_version, None);
    assert!(h.exception_state(exception_id).await?.0);
    assert_eq!(h.insight_status(insight_id).await?, "Resolved");
    // Decided: the next run finds nothing to check.
    assert_eq!(h.verify(&h.verifier()).await?.due, 0);
    Ok(())
}

#[tokio::test]
async fn no_deploy_is_waited_for_and_none_in_fourteen_days_cannot_be_verified() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let exception_id = h.exception("fp-waiting").await?;
    let waiting = h
        .merged_fix(
            Some(h.run("FixException", Some(exception_id), None).await?),
            Duration::days(2),
            Some("Exception"),
            Some(FIX_SHA),
        )
        .await?;
    let late = h
        .merged_fix(
            Some(h.run("FixException", Some(exception_id), None).await?),
            Duration::days(15),
            Some("Exception"),
            Some(FIX_SHA),
        )
        .await?;
    let no_commit = h
        .merged_fix(
            Some(h.run("FixException", Some(exception_id), None).await?),
            Duration::days(1),
            Some("Exception"),
            None,
        )
        .await?;
    let gone = h
        .merged_fix(
            Some(h.run("FixException", Some(Uuid::new_v4()), None).await?),
            Duration::days(1),
            Some("Exception"),
            Some(FIX_SHA),
        )
        .await?;
    // A deploy of another commit, before the fixes merged: none ships them.
    h.change(
        Utc::now() - Duration::hours(1),
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": EARLIER_SHA }),
    )
    .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!(
        (report.due, report.checked, report.failed),
        (4, 4, 0),
        "{report:?}"
    );
    let waiting_row = h.fix_row(waiting).await?;
    assert_eq!(
        waiting_row.production_status.as_deref(),
        Some("AwaitingDeploy")
    );
    assert_eq!(waiting_row.deployed_at, None);
    assert_eq!(
        h.fix_row(late).await?.production_summary.as_deref(),
        Some("No recorded deploy of the service contained the fix in the 14 days after it merged. Record deploys with their commit (the oneuptime deploy command, or the vcs.ref.head.revision resource attribute) to verify fixes in production.")
    );
    assert_eq!(
        h.fix_row(no_commit).await?.production_summary.as_deref(),
        Some("GitHub did not say which commit the pull request merged as, so no deploy can be matched to the fix.")
    );
    assert_eq!(
        h.fix_row(gone).await?.production_summary.as_deref(),
        Some("The exception this fix was opened for no longer exists, so it cannot be watched.")
    );
    for id in [late, no_commit, gone] {
        assert_eq!(
            h.fix_row(id).await?.production_status.as_deref(),
            Some("Unverifiable")
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_later_commit_ships_the_fix_when_github_says_it_is_ahead_and_is_asked_once() -> TestResult
{
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let app = Arc::new(github.serve().await?);
    let merged_ago = Duration::hours(30);
    let merged_at = Utc::now() - merged_ago;
    let exception_id = h.exception("fp-ahead").await?;
    let fix_id = h
        .merged_fix(
            Some(h.run("FixException", Some(exception_id), None).await?),
            merged_ago,
            Some("Exception"),
            Some(FIX_SHA),
        )
        .await?;
    // A deploy of an older commit, then one of a later commit.
    h.change(
        merged_at + Duration::minutes(30),
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": EARLIER_SHA, "service.version": "2.3.1" }),
    )
    .await?;
    h.change(
        merged_at + Duration::hours(1),
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": LATER_SHA, "service.version": "2.3.3" }),
    )
    .await?;
    h.occurrences("fp-ahead", &[merged_at + Duration::hours(3)])
        .await?;

    let verifier = h.verifier().with_github_app(Arc::clone(&app));
    h.verify(&verifier).await?;
    let row = h.fix_row(fix_id).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Regressed"),
        "{row:?}"
    );
    assert_eq!(row.deployed_commit_sha.as_deref(), Some(LATER_SHA));
    assert_eq!(row.deployed_version.as_deref(), Some("2.3.3"));
    assert_eq!(
        github.compares(),
        [
            format!("/repos/acme/api/compare/{FIX_SHA}...{EARLIER_SHA}"),
            format!("/repos/acme/api/compare/{FIX_SHA}...{LATER_SHA}"),
        ]
    );
    // One installation-wide token that reads commits and pull requests; the verdict comment
    // is written with the conversation's own.
    let tokens = github.tokens();
    assert_eq!(
        tokens.first(),
        Some(
            &json!({ "permissions": { "contents": "read", "metadata": "read", "pull_requests": "read" } })
        )
    );
    assert!(
        tokens.iter().skip(1).all(|token| token
            == &json!({ "permissions": { "issues": "write", "metadata": "read", "pull_requests": "write" } })),
        "{tokens:?}"
    );
    assert!(
        github
            .compare_calls()
            .iter()
            .all(|(method, authorization)| method == "GET" && authorization == "Bearer ghs-4242"),
        "{:?}",
        github.compare_calls()
    );
    assert_eq!(verifier.known_compares().lock().len(), 2);

    // A second fix of the same commit: the answers are remembered, GitHub is not asked again.
    let second = h
        .merged_fix(
            Some(h.run("FixException", Some(exception_id), None).await?),
            merged_ago,
            Some("Exception"),
            Some(FIX_SHA),
        )
        .await?;
    h.verify(&verifier).await?;
    assert_eq!(
        h.fix_row(second).await?.deployed_commit_sha.as_deref(),
        Some(LATER_SHA)
    );
    assert_eq!(github.compares().len(), 2);
    Ok(())
}

#[tokio::test]
async fn an_installation_not_bound_to_the_project_is_never_asked_so_only_the_fixs_commit_ships_it(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let app = Arc::new(github.serve().await?);
    sqlx::query(r#"UPDATE "Project" SET "gitHubAppInstallationId" = '9999' WHERE "_id" = $1"#)
        .bind(h.project_id)
        .execute(&h.pool)
        .await?;
    let merged_ago = Duration::hours(30);
    let exception_id = h.exception("fp-unbound").await?;
    let fix_id = h
        .merged_fix(
            Some(h.run("FixException", Some(exception_id), None).await?),
            merged_ago,
            Some("Exception"),
            Some(FIX_SHA),
        )
        .await?;
    h.change(
        Utc::now() - merged_ago + Duration::hours(1),
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": LATER_SHA }),
    )
    .await?;
    h.verify(&h.verifier().with_github_app(app)).await?;
    assert!(github.tokens().is_empty());
    assert!(github.compares().is_empty());
    assert_eq!(
        h.fix_row(fix_id).await?.production_status.as_deref(),
        Some("AwaitingDeploy")
    );
    Ok(())
}

#[tokio::test]
async fn a_fix_watched_with_a_check_this_server_does_not_run_is_left_as_it_is() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    // A TelemetryLeak fix when no DataSecurityFixVerifier is wired on this verifier, plus an
    // unknown check written by a newer server: both are left as they are.
    let fix_id = h
        .merged_fix(
            Some(h.run("FixSensitiveDataInTelemetry", None, None).await?),
            Duration::days(20),
            Some("TelemetryLeak"),
            Some(FIX_SHA),
        )
        .await?;
    let newer = h
        .merged_fix(
            None,
            Duration::days(20),
            Some("SomethingNewer"),
            Some(FIX_SHA),
        )
        .await?;
    let report = h.verify(&h.verifier()).await?;
    assert_eq!(
        (report.due, report.checked, report.not_checked_here),
        (2, 0, 2)
    );
    for id in [fix_id, newer] {
        let row = h.fix_row(id).await?;
        assert_eq!(row.production_status.as_deref(), Some("AwaitingDeploy"));
        assert_eq!(
            row.production_summary.as_deref(),
            Some("Merged. Waiting for a recorded deploy of the service that contains the fix.")
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_failing_operations_fix_keeps_its_baseline_and_a_thin_one_cannot_be_verified(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let merged_ago = Duration::days(2);
    let merged_at = Utc::now() - merged_ago;
    let evidence =
        json!({ "trace": { "serviceId": h.service_id.to_string(), "operationName": "POST /pay" } });
    let insight_id = h.insight("TraceFailingOperation", evidence.clone()).await?;
    let fix_id = h
        .merged_fix(
            Some(h.run("CodeRequest", None, Some(insight_id)).await?),
            merged_ago,
            Some("Exception"),
            Some(FIX_SHA),
        )
        .await?;
    // 200 spans of the operation in the week before the merge, 40 failed.
    h.spans("POST /pay", merged_at - Duration::days(1), 200, 40)
        .await?;
    h.verify(&h.verifier()).await?;
    let row = h.fix_row(fix_id).await?;
    let baseline = row.baseline.ok_or("no baseline kept")?;
    let operation = &baseline["operationFailure"];
    assert_eq!(operation["serviceId"], json!(h.service_id.to_string()));
    assert_eq!(operation["spanName"], json!("POST /pay"));
    assert_eq!(operation["insightId"], json!(insight_id.to_string()));
    assert_eq!(operation["spanCount"], json!(200));
    assert_eq!(operation["failedSpanCount"], json!(40));
    // No deploy yet: still waiting.
    assert_eq!(row.production_status.as_deref(), Some("AwaitingDeploy"));

    // An operation that failed too rarely before the merge cannot show a fix.
    let rare_insight = h
        .insight(
            "TraceFailingOperation",
            json!({ "trace": { "serviceId": h.service_id.to_string(), "operationName": "GET /rare" } }),
        )
        .await?;
    let rare = h
        .merged_fix(
            Some(h.run("CodeRequest", None, Some(rare_insight)).await?),
            merged_ago,
            Some("Exception"),
            Some(FIX_SHA),
        )
        .await?;
    h.spans("GET /rare", merged_at - Duration::days(1), 150, 3)
        .await?;
    h.verify(&h.verifier()).await?;
    let rare_row = h.fix_row(rare).await?;
    assert_eq!(rare_row.production_status.as_deref(), Some("Unverifiable"));
    assert_eq!(
        rare_row.production_summary.as_deref(),
        Some("Operation \"GET /rare\" had 3 failed spans out of 150 in the 7 days before the fix merged: too few to compare failure rates against.")
    );
    Ok(())
}

#[tokio::test]
async fn a_verified_fix_whose_service_burns_an_slo_much_faster_is_regressed() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let exception_id = h.exception("fp-collateral").await?;
    let fix_id = h
        .merged_fix(
            Some(h.run("FixException", Some(exception_id), None).await?),
            merged_ago,
            Some("Exception"),
            Some(FIX_SHA),
        )
        .await?;
    h.occurrences("fp-collateral", &spread(merged_at, 7, 70))
        .await?;
    let deployed_at = merged_at + Duration::hours(1);
    h.change(
        deployed_at,
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA }),
    )
    .await?;
    // An SLO of the service, burning 0.2x before the deploy and 4.5x after it.
    let slo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug",
               "targetPercentage", "isEnabled", "isArchived")
           VALUES ($1, 1, $2, 'Checkout Availability', $3, 99.9, TRUE, FALSE)"#,
    )
    .bind(slo_id)
    .bind(h.project_id)
    .bind(format!("checkout-availability-{slo_id}"))
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId") VALUES ($1, $2)"#,
    )
    .bind(slo_id)
    .bind(h.service_id)
    .execute(&h.pool)
    .await?;
    let history: String = (1..=12)
        .flat_map(|hour| {
            [
                (deployed_at - Duration::hours(hour), 0.2),
                (
                    deployed_at + Duration::minutes(10) + Duration::hours(hour),
                    4.5,
                ),
            ]
        })
        .map(|(bucket, value)| {
            format!(
                "{}\n",
                json!({
                    "projectId": h.project_id.to_string(),
                    "sloId": slo_id.to_string(),
                    "metricName": "burn.rate",
                    "bucketStart": to_the_second(bucket),
                    "value": value,
                    "version": 1,
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": to_the_second(bucket),
                })
            )
        })
        .collect();
    h.clickhouse
        .insert_json_each_row_bytes("SloHistoryLocal", history.as_bytes())
        .await?;

    h.verify(&h.verifier()).await?;
    let row = h.fix_row(fix_id).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Regressed"),
        "{row:?}"
    );
    let summary = row.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with("Regressed due to collateral side effects after commit 1a2b3c4 shipped the fix: SLO \"Checkout Availability\" error-budget burn 0.2x → 4.5x. (Target check passed: No occurrence in the "),
        "{summary}"
    );
    assert!(!h.exception_state(exception_id).await?.0);
    Ok(())
}

/// A fix production showed made things worse teaches its repository not to repeat it - what was
/// watched, what production showed and the version it shipped in, bound to the files OneUptime
/// AI changed and their folder - and a fix of a private incident teaches nothing, failing closed
/// (`captureFromProductionRegression`).
#[tokio::test]
async fn a_regressed_fix_teaches_its_repository_a_lesson_and_one_of_a_private_incident_none(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let exception_id = h.exception("fp-lesson").await?;
    let run_id = h.run("FixException", Some(exception_id), None).await?;
    sqlx::query(r#"UPDATE "AIRun" SET "codeChanges" = $2 WHERE "_id" = $1"#)
        .bind(run_id)
        .bind(json!({ "files": [{
            "path": "src/checkout/Card.ts",
            "status": "Modified",
            "additions": 3,
            "deletions": 1,
            "patch": "@@ -1 +1 @@\n-card.charge()\n+card?.charge()",
        }] }))
        .execute(&h.pool)
        .await?;
    let fix_id = h
        .merged_fix(Some(run_id), merged_ago, Some("Exception"), Some(FIX_SHA))
        .await?;
    // Before the merge: 21 occurrences in its week. A deploy with the fix an hour after the
    // merge, and one occurrence a day later.
    h.occurrences("fp-lesson", &spread(merged_at, 7, 21))
        .await?;
    let deployed_at = merged_at + Duration::hours(1);
    h.change(
        deployed_at,
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;
    h.occurrences("fp-lesson", &[deployed_at + Duration::days(1)])
        .await?;

    let lessons = LessonStore::new(Arc::new(LocalCacheBackend::new(64)));
    let verifier = h.verifier().with_lessons(LessonCapture::new(
        lessons.clone(),
        h.pool.clone(),
        Arc::clone(&h.service),
    ));
    let report = h.verify(&verifier).await?;
    assert_eq!((report.checked, report.failed), (1, 0), "{report:?}");
    assert_eq!(
        h.fix_row(fix_id).await?.production_status.as_deref(),
        Some("Regressed")
    );
    let (project, repository) = (h.project_id.to_string(), h.repository_id.to_string());
    let kept = lessons.list(&project, &repository, Utc::now()).await;
    assert_eq!(kept.len(), 1, "{kept:?}");
    let lesson = &kept[0];
    assert_eq!(lesson.source, LessonSource::ProductionRegression);
    assert_eq!(lesson.category, LessonCategory::ErrorHandling);
    assert_eq!(
        lesson.summary,
        "Avoid repeating regressed Exception fix: Fix the checkout"
    );
    assert_eq!(
        lesson.guidance,
        "A previously merged AI fix regressed in production (Exception). Production verdict: The exception happened once after version 2.3.2 shipped the fix, so the fix did not stop it.. Deployed version: 2.3.2. Regressed files: src/checkout/Card.ts. Verify root-cause fix and add regression coverage before modifying these files."
    );
    assert_eq!(
        lesson.file_patterns,
        vec![
            "src/checkout/Card.ts".to_string(),
            "src/checkout".to_string()
        ]
    );
    assert_eq!(lesson.pull_request_number, Some(41));
    assert_eq!(
        lesson.pull_request_url.as_deref(),
        Some("https://github.com/acme/api/pull/41")
    );
    // A regressed fix is decided: the next check reads it no more, and keeps nothing again.
    let report = h.verify(&verifier).await?;
    assert_eq!(report.due, 0, "{report:?}");
    assert_eq!(
        lessons.list(&project, &repository, Utc::now()).await.len(),
        1
    );

    // The fix of a private incident regresses too: what it teaches could tell a reader of the
    // repository what they may not read.
    let (incident_id, state_id, severity_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Created', $3, '#ef4444', 1, true, false)"#,
    )
    .bind(state_id)
    .bind(h.project_id)
    .bind(format!("created-{state_id}"))
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', $3, '#ef4444', 1)"#,
    )
    .bind(severity_id)
    .bind(h.project_id)
    .bind(format!("sev1-{severity_id}"))
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "isPrivate")
           VALUES ($1, 1, $2, 'Checkout down', $3, $4, $5, true)"#,
    )
    .bind(incident_id)
    .bind(h.project_id)
    .bind(format!("checkout-down-{incident_id}"))
    .bind(state_id)
    .bind(severity_id)
    .execute(&h.pool)
    .await?;
    let private_exception = h.exception("fp-private").await?;
    let private_run = h.run("FixException", Some(private_exception), None).await?;
    sqlx::query(r#"UPDATE "AIRun" SET "carriedIncidentIds" = $2 WHERE "_id" = $1"#)
        .bind(private_run)
        .bind(json!([incident_id.to_string()]))
        .execute(&h.pool)
        .await?;
    let private_fix = h
        .merged_fix(
            Some(private_run),
            merged_ago,
            Some("Exception"),
            Some(FIX_SHA),
        )
        .await?;
    h.occurrences("fp-private", &spread(merged_at, 7, 21))
        .await?;
    h.occurrences("fp-private", &[deployed_at + Duration::days(1)])
        .await?;
    let report = h.verify(&verifier).await?;
    assert_eq!((report.checked, report.failed), (1, 0), "{report:?}");
    assert_eq!(
        h.fix_row(private_fix).await?.production_status.as_deref(),
        Some("Regressed")
    );
    assert_eq!(
        lessons.list(&project, &repository, Utc::now()).await.len(),
        1
    );
    Ok(())
}

/// A slow operation's fix, checked by its p99 (`PerformanceFixWatch`): the week before the merge
/// is kept as its baseline, and once the deployed fix has run a day on enough spans, a p99 at
/// least a fifth lower is verified and resolves the latency insight that asked for it, while
/// one no lower is regressed - here a slow trace's fix, measured by the operation its finding
/// slows in the service the trace came from.
#[tokio::test]
async fn a_slow_operations_fix_is_verified_when_its_p99_falls_by_a_fifth_and_regressed_when_not(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let insight_id = h
        .insight(
            "TraceLatencyRegression",
            json!({ "latency": { "operationName": "GET /orders" } }),
        )
        .await?;
    let faster = h
        .merged_fix(
            Some(h.run("FixPerformance", None, Some(insight_id)).await?),
            merged_ago,
            Some("Performance"),
            Some(FIX_SHA),
        )
        .await?;
    let trace_run = h.run("FixPerformance", None, None).await?;
    sqlx::query(r#"UPDATE "AIRun" SET "taskContext" = $2 WHERE "_id" = $1"#)
        .bind(trace_run)
        .bind(json!({
            "serviceName": "checkout",
            "performanceFindings": [{
                "findingType": "NPlusOneQuery",
                "parentSpanName": "POST /checkout",
                "implicatedSpans": [{ "spanId": "s1", "name": "SELECT carts", "durationMs": 30 }],
            }],
        }))
        .execute(&h.pool)
        .await?;
    let slower = h
        .merged_fix(
            Some(trace_run),
            merged_ago,
            Some("Performance"),
            Some(FIX_SHA),
        )
        .await?;
    // The week before the merge: 150 spans of each operation. A deploy with the fix an hour
    // after the merge, and 150 more of each a day later.
    h.spans_lasting("GET /orders", merged_at - Duration::days(2), 150, 0, 2400)
        .await?;
    h.spans_lasting("POST /checkout", merged_at - Duration::days(2), 150, 0, 500)
        .await?;
    let deployed_at = merged_at + Duration::hours(1);
    h.change(
        deployed_at,
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;
    h.spans_lasting("GET /orders", deployed_at + Duration::days(1), 150, 0, 300)
        .await?;
    h.spans_lasting(
        "POST /checkout",
        deployed_at + Duration::days(1),
        150,
        0,
        600,
    )
    .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (2, 0), "{report:?}");
    let row = h.fix_row(faster).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Verified"),
        "{row:?}"
    );
    let summary = row.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with("The p99 of \"GET /orders\" fell from 2.4 s to 300 ms in the ")
            && summary.ends_with(" since version 2.3.2 shipped the fix (150 spans)."),
        "{summary}"
    );
    let baseline = row.baseline.unwrap_or_default();
    assert_eq!(
        baseline["performance"]["serviceId"],
        json!(h.service_id.to_string())
    );
    assert_eq!(baseline["performance"]["spanName"], json!("GET /orders"));
    assert_eq!(
        baseline["performance"]["insightId"],
        json!(insight_id.to_string())
    );
    assert_eq!(baseline["performance"]["spanCount"], json!(150));
    assert_eq!(baseline["performance"]["p99Ms"], json!(2400.0));
    assert_eq!(h.insight_status(insight_id).await?, "Resolved");

    let row = h.fix_row(slower).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Regressed"),
        "{row:?}"
    );
    let summary = row.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with("The p99 of \"POST /checkout\" is 600 ms in the ")
            && summary.ends_with(
                "(150 spans), against 500 ms in the 7 days before it merged, so the fix did not make it faster."
            ),
        "{summary}"
    );
    assert_eq!(
        row.baseline.unwrap_or_default()["performance"]["spanName"],
        json!("POST /checkout")
    );
    Ok(())
}

/// An incident's (or an alert's) world: its states, a severity, and the monitor that raises it.
struct Raised {
    monitor_id: Uuid,
    created_state_id: Uuid,
    resolved_state_id: Uuid,
    severity_id: Uuid,
}

impl Harness {
    /// The project's incident states (created, then resolved), a severity, and the monitor
    /// "API health".
    async fn raised(&self) -> Result<Raised, Box<dyn std::error::Error>> {
        let raised = Raised {
            monitor_id: Uuid::new_v4(),
            created_state_id: Uuid::new_v4(),
            resolved_state_id: Uuid::new_v4(),
            severity_id: Uuid::new_v4(),
        };
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
               VALUES ('{created}', 1, '{project}', 'Created', 'created-{created}', '#ef4444', 1, true, false),
                      ('{resolved}', 1, '{project}', 'Resolved', 'resolved-{resolved}', '#22c55e', 3, false, true);
               INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('{severity}', 1, '{project}', 'Sev1', 'sev1-{severity}', '#ef4444', 1);
               INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState")
               VALUES ('{created}', 1, '{project}', 'Created', '#ef4444', 1, true, false),
                      ('{resolved}', 1, '{project}', 'Resolved', '#22c55e', 3, false, true);
               INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('{severity}', 1, '{project}', 'Sev1', 'a-sev1-{severity}', '#ef4444', 1);
               INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
               VALUES ('{monitor}', 1, '{project}', 'Operational', 'operational-{monitor}', '#22c55e', 1);
               INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ('{monitor}', 1, '{project}', 'API health', 'api-health-{monitor}', 'Manual', '{monitor}');"#,
            created = raised.created_state_id,
            resolved = raised.resolved_state_id,
            severity = raised.severity_id,
            monitor = raised.monitor_id,
            project = self.project_id,
        )))
        .execute(&self.pool)
        .await?;
        Ok(raised)
    }

    /// An incident numbered `number` the monitor raised at `at`, resolved unless `open`.
    async fn incident_raised(
        &self,
        raised: &Raised,
        number: i32,
        at: DateTime<Utc>,
        open: bool,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                   "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
                   "incidentNumberWithPrefix", "createdAt")
               VALUES ($1, 1, $2, 'API is down', $3, $4, $5, $6, $7, $8)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(format!("api-down-{id}"))
        .bind(if open {
            raised.created_state_id
        } else {
            raised.resolved_state_id
        })
        .bind(raised.severity_id)
        .bind(number)
        .bind(format!("INC-{number}"))
        .bind(at)
        .execute(&self.pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(id)
            .bind(raised.monitor_id)
            .execute(&self.pool)
            .await?;
        Ok(id)
    }

    /// An alert numbered `number` the monitor raised at `at`, resolved.
    async fn alert_raised(
        &self,
        raised: &Raised,
        number: i32,
        at: DateTime<Utc>,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
                   "alertSeverityId", "monitorId", "alertNumber", "createdAt")
               VALUES ($1, 1, $2, 'Latency is high', $3, $4, $5, $6, $7)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(raised.resolved_state_id)
        .bind(raised.severity_id)
        .bind(raised.monitor_id)
        .bind(number)
        .bind(at)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// An investigation's fix of `incident_id` (or `alert_id`): its run, and its pull request
    /// that merged `merged_ago` ago, watched for recurrence.
    async fn recurrence_fix(
        &self,
        incident_id: Option<Uuid>,
        alert_id: Option<Uuid>,
        merged_ago: Duration,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let run_id = self.run("FixFromIncident", None, None).await?;
        sqlx::query(
            r#"UPDATE "AIRun" SET "triggeredByIncidentId" = $2, "triggeredByAlertId" = $3 WHERE "_id" = $1"#,
        )
        .bind(run_id)
        .bind(incident_id)
        .bind(alert_id)
        .execute(&self.pool)
        .await?;
        self.merged_fix(Some(run_id), merged_ago, Some("Recurrence"), Some(FIX_SHA))
            .await
    }

    /// What the incident's (or alert's) feed says, in the order written.
    async fn feed(
        &self,
        table: &str,
        key: &str,
        id: Uuid,
    ) -> Result<Vec<(String, Option<String>)>, Box<dyn std::error::Error>> {
        let event_type = if table == "IncidentFeed" {
            "incidentFeedEventType"
        } else {
            "alertFeedEventType"
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "feedInfoInMarkdown", "displayColor" FROM "{table}"
               WHERE "{key}" = $1 AND "{event_type}" = 'AutoRemediation' ORDER BY "createdAt""#
        )))
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|row| {
                (
                    row.try_get::<String, _>("feedInfoInMarkdown")
                        .unwrap_or_default(),
                    row.try_get::<Option<String>, _>("displayColor")
                        .ok()
                        .flatten(),
                )
            })
            .collect())
    }
}

/// An investigation's fix, watched for what its incident's monitor raises: quiet long enough to
/// expect three at its rate before is verified, and said so on the incident's feed; a new
/// incident from the monitor after the deploy is regressed, and said so on both incidents'.
#[tokio::test]
async fn an_incidents_fix_is_verified_when_its_monitor_stays_quiet_and_regressed_when_it_raises_another(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let raised = h.raised().await?;
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    // In the month before the merge the monitor raised 90 incidents, 3 a day; the one the fix
    // was opened for is among them, and one older than the month is not counted.
    let mut investigated = None;
    for (index, at) in spread(merged_at, 30, 90).into_iter().enumerate() {
        let number = i32::try_from(index).unwrap_or_default() + 1;
        let id = h.incident_raised(&raised, number, at, false).await?;
        investigated.get_or_insert(id);
    }
    h.incident_raised(&raised, 500, merged_at - Duration::days(40), false)
        .await?;
    let investigated = investigated.ok_or("no incident")?;
    let quiet = h
        .recurrence_fix(Some(investigated), None, merged_ago)
        .await?;
    // The deploy that ships it, an hour after the merge, recorded for the whole project.
    let deployed_at = merged_at + Duration::hours(1);
    h.change(
        deployed_at,
        None,
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (1, 0), "{report:?}");
    let row = h.fix_row(quiet).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Verified"),
        "{row:?}"
    );
    let summary = row.production_summary.clone().unwrap_or_default();
    assert!(
        summary.starts_with("Monitor \"API health\" raised no incident in the ")
            && summary.ends_with(
                " since version 2.3.2 shipped the fix; it raised 90 incidents in the 30 days before the fix."
            ),
        "{summary}"
    );
    let baseline = row.baseline.unwrap_or_default();
    assert_eq!(baseline["recurrence"]["subjectKind"], json!("incident"));
    assert_eq!(
        baseline["recurrence"]["monitorIds"],
        json!([raised.monitor_id.to_string()])
    );
    assert_eq!(baseline["recurrence"]["count"], json!(90));
    assert_eq!(row.deployed_version.as_deref(), Some("2.3.2"));
    // Said on the investigated incident's feed.
    let feed = h.feed("IncidentFeed", "incidentId", investigated).await?;
    assert_eq!(
        feed,
        vec![(
            format!("✅ **OneUptime AI's fix worked in production:** {summary} [Pull request #41](https://github.com/acme/api/pull/41)"),
            Some("#22c55e".to_string())
        )]
    );

    // Another fix of the same incident: the monitor raised INC-777 after the rollout grace.
    let regressed = h
        .recurrence_fix(Some(investigated), None, merged_ago)
        .await?;
    let recurrence = h
        .incident_raised(&raised, 777, deployed_at + Duration::hours(5), false)
        .await?;
    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (1, 0), "{report:?}");
    let row = h.fix_row(regressed).await?;
    assert_eq!(row.production_status.as_deref(), Some("Regressed"));
    assert_eq!(
        row.production_summary.as_deref(),
        Some("Monitor \"API health\" raised incident INC-777 after version 2.3.2 shipped the fix, so the fix did not stop it.")
    );
    let feed = h.feed("IncidentFeed", "incidentId", investigated).await?;
    assert_eq!(feed.len(), 2, "{feed:?}");
    assert_eq!(
        feed[1],
        (
            "⚠️ **OneUptime AI's fix did not stop this:** Monitor \"API health\" raised incident INC-777 after version 2.3.2 shipped the fix, so the fix did not stop it. [Pull request #41](https://github.com/acme/api/pull/41)".to_string(),
            Some("#ef4444".to_string())
        )
    );
    // And on the recurrence's, so whoever answers it knows a fix already shipped.
    assert_eq!(
        h.feed("IncidentFeed", "incidentId", recurrence).await?,
        vec![(
            "⚠️ **This happened again after an AI fix shipped:** OneUptime AI's fix for incident INC-1 shipped in version 2.3.2, and monitor \"API health\" raised this incident since, so its root cause may not be fixed. [Pull request #41](https://github.com/acme/api/pull/41)".to_string(),
            Some("#ef4444".to_string())
        )]
    );
    // Decided: the next run finds nothing to check.
    assert_eq!(h.verify(&h.verifier()).await?.due, 0);
    Ok(())
}

/// An open incident of the monitor keeps a fix watched - the monitor raises no other while one
/// is - and is remembered, so quiet counts from after it; an alert's fix is watched by its
/// alerts; a subject no monitor raised, or one that is gone, cannot be watched.
#[tokio::test]
async fn an_open_incident_keeps_a_fix_watched_and_a_subject_without_a_monitor_cannot_be_verified(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let raised = h.raised().await?;
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let investigated = h
        .incident_raised(&raised, 1, merged_at - Duration::days(2), false)
        .await?;
    for (index, at) in spread(merged_at, 30, 30).into_iter().enumerate() {
        h.incident_raised(
            &raised,
            100 + i32::try_from(index).unwrap_or_default(),
            at,
            false,
        )
        .await?;
    }
    // Still open since before the merge.
    h.incident_raised(&raised, 99, merged_at - Duration::hours(3), true)
        .await?;
    let watched = h
        .recurrence_fix(Some(investigated), None, merged_ago)
        .await?;
    // An alert's fix: the monitor raised 60 alerts in the month before, none since.
    let alert = h
        .alert_raised(&raised, 5, merged_at - Duration::days(1))
        .await?;
    for (index, at) in spread(merged_at, 30, 59).into_iter().enumerate() {
        h.alert_raised(&raised, 10 + i32::try_from(index).unwrap_or_default(), at)
            .await?;
    }
    let alert_fix = h.recurrence_fix(None, Some(alert), merged_ago).await?;
    // An incident no monitor raised, and one that is gone.
    let unmonitored = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, 1, $2, 'Reported by hand', $3, $4, $5, 3)"#,
    )
    .bind(unmonitored)
    .bind(h.project_id)
    .bind(format!("by-hand-{unmonitored}"))
    .bind(raised.resolved_state_id)
    .bind(raised.severity_id)
    .execute(&h.pool)
    .await?;
    let by_hand = h
        .recurrence_fix(Some(unmonitored), None, merged_ago)
        .await?;
    let gone = h
        .recurrence_fix(Some(Uuid::new_v4()), None, merged_ago)
        .await?;
    h.change(
        merged_at + Duration::hours(1),
        None,
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (4, 0), "{report:?}");
    let row = h.fix_row(watched).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Watching"),
        "{row:?}"
    );
    assert_eq!(
        row.production_summary.as_deref(),
        Some("Version 2.3.2 shipped the fix. Monitor \"API health\" has raised no incident since, but one of its incidents is still open, and it raises no other while one is; it raised 32 incidents in the 30 days before the fix.")
    );
    assert!(row.baseline.unwrap_or_default()["recurrence"]["openSeenAt"]
        .as_str()
        .is_some_and(|at| at.ends_with('Z')));
    // Watched, not decided: nothing on the incident's feed.
    assert!(h
        .feed("IncidentFeed", "incidentId", investigated)
        .await?
        .is_empty());

    let row = h.fix_row(alert_fix).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Verified"),
        "{row:?}"
    );
    let summary = row.production_summary.clone().unwrap_or_default();
    assert!(
        summary.starts_with("Monitor \"API health\" raised no alert in the ")
            && summary.ends_with("; it raised 60 alerts in the 30 days before the fix."),
        "{summary}"
    );
    let feed = h.feed("AlertFeed", "alertId", alert).await?;
    assert_eq!(feed.len(), 1, "{feed:?}");
    assert!(feed[0]
        .0
        .starts_with("✅ **OneUptime AI's fix worked in production:** Monitor"));

    assert_eq!(
        h.fix_row(by_hand).await?.production_summary.as_deref(),
        Some("No monitor raised the incident this fix was opened for, so there is no monitor to watch for it again.")
    );
    assert_eq!(
        h.fix_row(by_hand).await?.production_status.as_deref(),
        Some("Unverifiable")
    );
    let row = h.fix_row(gone).await?;
    assert_eq!(
        (row.production_status.as_deref(), row.production_summary.as_deref()),
        (
            Some("Unverifiable"),
            Some("The incident or alert this fix was opened for no longer exists, so whether it happens again cannot be watched.")
        )
    );
    Ok(())
}

/// The Profiler's answers, as the Profile check reads them: CPU samples and the function's focus,
/// one figure for the week before the merge and one since the deploy - told apart by when each
/// window starts - and every window it was asked for.
struct FakeProfiles {
    merged_at: DateTime<Utc>,
    /// The function's own share before the merge and since the deploy, 0-100, and the samples
    /// of each window.
    before: (f64, u64),
    since: (f64, u64),
    asked: Mutex<Vec<Value>>,
}

#[async_trait]
impl TelemetryReads for FakeProfiles {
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
        props: &InteractionProps,
        _project_id: Uuid,
        body: &Value,
    ) -> Result<Value, DbError> {
        assert!(props.is_root, "the check reads profiles as OneUptime");
        let (_, samples) = self.window_of(body);
        Ok(json!({ "profileTypes": [
            { "profileType": "cpu", "unit": "nanoseconds", "sampleCount": samples.to_string(), "profileCount": 4 },
        ] }))
    }

    async fn function_focus(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        body: &Value,
    ) -> Result<Value, DbError> {
        self.asked.lock().push(body.clone());
        let (share, samples) = self.window_of(body);
        // Its own time, of a window of 1000.
        let own = share * 10.0;
        Ok(json!({
            "functionName": "parse", "fileName": "src/parse.ts", "lineNumber": 12,
            "selfValue": own, "totalValue": own, "sampleCount": (samples as f64 * share / 100.0) as u64,
            "windowTotal": 1000, "windowSampleCount": samples, "truncated": false,
            "callees": { "functionName": "parse", "fileName": "src/parse.ts", "selfValue": own, "totalValue": own, "children": [] },
            "callers": { "children": [] },
        }))
    }
}

impl FakeProfiles {
    fn window_of(&self, body: &Value) -> (f64, u64) {
        let start = body["startTime"]
            .as_str()
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.with_timezone(&Utc));
        match start {
            Some(start) if start >= self.merged_at => self.since,
            _ => self.before,
        }
    }
}

/// A profile fix, watched by its function's own-code share: a quarter lower since the deploy
/// is verified and resolves its insight, no lower is regressed and reopens it, a thin week
/// before the merge cannot be compared with.
#[tokio::test]
async fn a_profile_fix_is_verified_when_its_functions_share_falls_by_a_quarter_and_regressed_when_not(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let evidence = json!({ "profile": {
        "functionName": "parse", "fileName": "src/parse.ts", "profileType": "cpu", "category": "cpu",
    } });
    let harness = &h;
    let profile_fix = |insight_id: Uuid| async move {
        let run_id = harness.run("CodeRequest", None, Some(insight_id)).await?;
        harness
            .merged_fix(Some(run_id), merged_ago, Some("Profile"), Some(FIX_SHA))
            .await
    };
    h.change(
        merged_at + Duration::hours(1),
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;
    let verify = |before: (f64, u64), since: (f64, u64)| {
        let profiles = Arc::new(FakeProfiles {
            merged_at,
            before,
            since,
            asked: Mutex::new(Vec::new()),
        });
        (
            h.verifier()
                .with_profiles(Arc::clone(&profiles) as Arc<dyn TelemetryReads>),
            profiles,
        )
    };

    // 40% before, 10% since: verified, and its insight resolved.
    let faster_insight = h.insight("ProfileHotspot", evidence.clone()).await?;
    let faster = profile_fix(faster_insight).await?;
    let (verifier, profiles) = verify((40.0, 1000), (10.0, 1500));
    let report = h.verify(&verifier).await?;
    assert_eq!((report.checked, report.failed), (1, 0), "{report:?}");
    let row = h.fix_row(faster).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Verified"),
        "{row:?}"
    );
    let summary = row.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with("\"parse\"'s share of CPU time fell from 40% to 10% in the ")
            && summary.ends_with(" since version 2.3.2 shipped the fix (1,500 samples)."),
        "{summary}"
    );
    let baseline = row.baseline.unwrap_or_default();
    assert_eq!(
        baseline["profile"],
        json!({
            "serviceId": h.service_id.to_string(),
            "functionName": "parse",
            "fileName": "src/parse.ts",
            "profileType": "cpu",
            "category": "cpu",
            "insightId": faster_insight.to_string(),
            "ownShare": 40.0,
            "windowSampleCount": 1000.0,
            "functionSampleCount": 400.0,
            "from": baseline["profile"]["from"].clone(),
            "to": baseline["profile"]["to"].clone(),
        })
    );
    assert_eq!(h.insight_status(faster_insight).await?, "Resolved");
    // The function was read in the service, of the CPU kind, before the merge and since.
    let asked = profiles.asked.lock().clone();
    assert_eq!(asked.len(), 2, "{asked:?}");
    for body in &asked {
        assert_eq!(body["serviceIds"], json!([h.service_id.to_string()]));
        assert_eq!(body["functionName"], json!("parse"));
        assert_eq!(body["fileName"], json!("src/parse.ts"));
        assert_eq!(body["profileTypes"], json!(["cpu"]));
    }

    // 40% before, 45% since: regressed, and its insight back where it was: in front of people, or
    // for a suggestion and for what is expected among what is only noted.
    for (severity, judged, back_to) in [
        ("High", None, "ActionRequired"),
        ("Low", None, "Detected"),
        ("Medium", Some("code-fault"), "ActionRequired"),
        ("Medium", Some("user-error"), "Detected"),
    ] {
        let slower_insight = h.insight("ProfileHotspot", evidence.clone()).await?;
        sqlx::query(
            r#"UPDATE "AIInsight" SET "severity" = $2, "classification" = $3 WHERE "_id" = $1"#,
        )
        .bind(slower_insight)
        .bind(severity)
        .bind(judged)
        .execute(&h.pool)
        .await?;
        let slower = profile_fix(slower_insight).await?;
        let (verifier, _) = verify((40.0, 1000), (45.0, 1500));
        h.verify(&verifier).await?;
        let row = h.fix_row(slower).await?;
        assert_eq!(
            row.production_status.as_deref(),
            Some("Regressed"),
            "{row:?}"
        );
        assert!(row
            .production_summary
            .unwrap_or_default()
            .starts_with("\"parse\" still takes 45% of CPU time in the "));
        assert_eq!(h.insight_status(slower_insight).await?, back_to);
    }

    // A week of 150 samples before the merge: nothing to compare with, before any deploy.
    let thin_insight = h.insight("ProfileHotspot", evidence).await?;
    let thin = profile_fix(thin_insight).await?;
    let (verifier, _) = verify((40.0, 150), (10.0, 1500));
    h.verify(&verifier).await?;
    let row = h.fix_row(thin).await?;
    assert_eq!(
        (row.production_status.as_deref(), row.production_summary.as_deref()),
        (
            Some("Unverifiable"),
            Some("The service recorded 150 profile samples in the 7 days before the fix merged: too few to measure \"parse\"'s share of CPU time against.")
        )
    );

    // A fix whose task names no profile insight cannot be measured.
    let unnamed = h
        .merged_fix(
            Some(h.run("CodeRequest", None, None).await?),
            merged_ago,
            Some("Profile"),
            Some(FIX_SHA),
        )
        .await?;
    let (verifier, _) = verify((40.0, 1000), (10.0, 1500));
    h.verify(&verifier).await?;
    assert_eq!(
        h.fix_row(unnamed).await?.production_summary.as_deref(),
        Some("The task that opened this fix names no profile insight, so the function it optimized cannot be measured.")
    );
    Ok(())
}

impl Harness {
    /// One span of the checkout service named `name` at `at`, with `attributes`.
    async fn span_with(
        &self,
        name: &str,
        at: DateTime<Utc>,
        attributes: Value,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let nanos = at.timestamp_nanos_opt().unwrap_or_default();
        let line = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": self.project_id.to_string(),
            "primaryEntityId": self.service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "startTime": precise(at),
            "endTime": precise(at + Duration::milliseconds(20)),
            "startTimeUnixNano": nanos,
            "endTimeUnixNano": nanos + 20_000_000,
            "durationUnixNano": 20_000_000,
            "traceId": Uuid::new_v4().simple().to_string(),
            "spanId": "00000000000000ff",
            "statusCode": 1,
            "name": name,
            "kind": "SPAN_KIND_SERVER",
            "isRootSpan": true,
            "attributes": attributes,
            "retentionDate": to_the_second(at + Duration::days(30)),
            "createdAt": to_the_second(at),
        });
        self.clickhouse
            .insert_json_each_row_bytes("SpanItemV3Local", format!("{line}\n").as_bytes())
            .await?;
        Ok(())
    }
}

/// A telemetry improvement, watched for what its pull request adds: the text quoted on the
/// lines its diff adds, less what the service sent already, arriving from the deployed fix is
/// verified; a project-wide fix that adds nothing new cannot be watched at all.
#[tokio::test]
async fn a_telemetry_improvement_is_verified_when_what_its_diff_adds_arrives_from_the_deploy(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let app = Arc::new(github.serve().await?);
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    // A tracing improvement of the checkout service, pull request #41.
    let tracing = h.run("ImproveTracing", None, None).await?;
    sqlx::query(r#"UPDATE "AIRun" SET "taskContext" = $2 WHERE "_id" = $1"#)
        .bind(tracing)
        .bind(json!({ "telemetryServiceId": h.service_id.to_string() }))
        .execute(&h.pool)
        .await?;
    let traced = h
        .merged_fix(Some(tracing), merged_ago, Some("Telemetry"), Some(FIX_SHA))
        .await?;
    // An instrumentation fix of the whole project, pull request #42, which quotes only what was
    // sent already.
    let instrumented = h
        .merged_fix(
            Some(h.run("ImproveInstrumentation", None, None).await?),
            merged_ago,
            Some("Telemetry"),
            Some(FIX_SHA),
        )
        .await?;
    sqlx::query(r#"UPDATE "AIAgentTaskPullRequest" SET "pullRequestNumber" = 42 WHERE "_id" = $1"#)
        .bind(instrumented)
        .execute(&h.pool)
        .await?;
    // The week before the merge: "GET /orders" spans, nothing of what #41 adds.
    h.spans("GET /orders", merged_at - Duration::days(2), 200, 0)
        .await?;
    let deployed_at = merged_at + Duration::hours(1);
    h.change(
        deployed_at,
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;
    // Since the deploy: the span #41 names, and its attribute on another span.
    h.spans("checkout.pay", deployed_at + Duration::hours(2), 50, 0)
        .await?;
    h.span_with(
        "GET /orders",
        deployed_at + Duration::hours(3),
        json!({ "order.id": "7" }),
    )
    .await?;

    let verifier = h.verifier().with_github_app(Arc::clone(&app));
    let report = h.verify(&verifier).await?;
    assert_eq!((report.checked, report.failed), (2, 0), "{report:?}");
    let row = h.fix_row(traced).await?;
    assert_eq!(
        (row.production_status.as_deref(), row.production_summary.as_deref()),
        (
            Some("Verified"),
            Some("Version 2.3.2 sends what the fix adds: span \"checkout.pay\" and span attribute \"order.id\".")
        ),
        "{row:?}"
    );
    let baseline = row.baseline.unwrap_or_default();
    assert_eq!(
        baseline["telemetry"]["serviceId"],
        json!(h.service_id.to_string())
    );
    assert_eq!(baseline["telemetry"]["signals"], json!(["Spans"]));
    // What was sent before the merge is not what the fix adds.
    assert_eq!(
        baseline["telemetry"]["candidates"],
        json!(["checkout.pay", "order.id"])
    );
    assert_eq!(baseline["telemetry"]["spanCount"], json!(200));
    assert_eq!(baseline["telemetry"]["logCount"], json!(0));
    // Read with the fix's installation's read-only token.
    assert!(github
        .seen
        .lock()
        .iter()
        .any(|seen| seen.path == "/repos/acme/api/pulls/41/files"
            && seen.authorization == "Bearer ghs-4242"));

    let row = h.fix_row(instrumented).await?;
    assert_eq!(
        (row.production_status.as_deref(), row.production_summary.as_deref()),
        (
            Some("Unverifiable"),
            Some("The fix's changes quote no span name, attribute key or log text that was not sent already, and it names no service whose telemetry to follow, so there is nothing to look for in production.")
        )
    );
    assert_eq!(
        row.baseline.unwrap_or_default()["telemetry"]["candidates"],
        json!([])
    );
    Ok(())
}

impl Harness {
    /// One log line of the checkout service, of `severity`, saying `body`, at each of `times`.
    async fn logs(
        &self,
        body: &str,
        severity: &str,
        times: &[DateTime<Utc>],
    ) -> Result<(), Box<dyn std::error::Error>> {
        let lines: String = times
            .iter()
            .map(|time| {
                format!(
                    "{}\n",
                    json!({
                        "_id": Uuid::new_v4().to_string(),
                        "projectId": self.project_id.to_string(),
                        "primaryEntityId": self.service_id.to_string(),
                        "primaryEntityType": "OpenTelemetry",
                        "time": precise(*time),
                        "timeUnixNano": time.timestamp_nanos_opt().unwrap_or_default(),
                        "severityText": severity,
                        "body": body,
                        "attributes": {},
                        "retentionDate": to_the_second(*time + Duration::days(30)),
                        "createdAt": to_the_second(*time),
                    })
                )
            })
            .collect();
        self.clickhouse
            .insert_json_each_row_bytes("LogItemV3Local", lines.as_bytes())
            .await?;
        Ok(())
    }

    /// A merged fix of the log insight of `insight_type` with `evidence`, watched for its logs.
    async fn log_fix(
        &self,
        insight_type: &str,
        evidence: Value,
        merged_ago: Duration,
    ) -> Result<(Uuid, Uuid), Box<dyn std::error::Error>> {
        let insight_id = self.insight(insight_type, evidence).await?;
        let run_id = self.run("CodeRequest", None, Some(insight_id)).await?;
        let fix_id = self
            .merged_fix(Some(run_id), merged_ago, Some("LogPattern"), Some(FIX_SHA))
            .await?;
        Ok((fix_id, insight_id))
    }
}

/// An error log spike's fix, watched by the service's Error and Fatal logs: their rate down by
/// at least half since the deploy is verified, and resolves the insight.
#[tokio::test]
async fn an_error_log_spikes_fix_is_verified_when_the_services_error_logs_fall_by_half(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let (fix_id, insight_id) = h.log_fix("ErrorLogSpike", json!({}), merged_ago).await?;
    // 168 error logs in the week before the merge: one an hour. Info lines are not counted.
    h.logs("payment declined", "Error", &spread(merged_at, 7, 168))
        .await?;
    h.logs("request served", "Information", &spread(merged_at, 7, 50))
        .await?;
    let deployed_at = merged_at + Duration::hours(1);
    h.change(
        deployed_at,
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;
    // Five since the deploy, over three days.
    h.logs("payment declined", "Fatal", &spread(now, 2, 5))
        .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (1, 0), "{report:?}");
    let row = h.fix_row(fix_id).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Verified"),
        "{row:?}"
    );
    let summary = row.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with(
            "Error logs from \"checkout\" fell from 1.0/hr to <0.1/hr (5 lines in the "
        ) && summary.ends_with(" since version 2.3.2 shipped the fix)."),
        "{summary}"
    );
    let baseline = row.baseline.unwrap_or_default();
    assert_eq!(baseline["logPattern"]["kind"], json!("ErrorLogSpike"));
    assert_eq!(
        baseline["logPattern"]["serviceId"],
        json!(h.service_id.to_string())
    );
    assert_eq!(baseline["logPattern"]["matchedCount"], json!(168.0));
    assert_eq!(h.insight_status(insight_id).await?, "Resolved");
    Ok(())
}

/// An error log pattern's fix, watched by the lines holding its search text: as many since the
/// deploy as before is regressed and reopens the insight; a pattern seen twice before the merge
/// cannot be compared with.
#[tokio::test]
async fn an_error_patterns_fix_is_regressed_while_its_lines_keep_coming_and_a_rare_one_cannot_be_told(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let service = h.service_id.to_string();
    let (refused, refused_insight) = h
        .log_fix(
            "LogErrorPattern",
            json!({ "log": { "serviceId": service, "searchText": "Connection refused" } }),
            merged_ago,
        )
        .await?;
    let (rare, _) = h
        .log_fix(
            "LogErrorPattern",
            json!({ "log": { "serviceId": service, "searchText": "Disk full" } }),
            merged_ago,
        )
        .await?;
    h.logs(
        "Connection refused to redis:6379",
        "Error",
        &spread(merged_at, 7, 100),
    )
    .await?;
    h.logs("Disk full on /var", "Error", &spread(merged_at, 7, 2))
        .await?;
    let deployed_at = merged_at + Duration::hours(1);
    h.change(
        deployed_at,
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;
    h.logs(
        "Connection refused to redis:6379",
        "Error",
        &spread(now, 2, 60),
    )
    .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (2, 0), "{report:?}");
    let row = h.fix_row(refused).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Regressed"),
        "{row:?}"
    );
    let summary = row.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with("The error log pattern is still occurring at ")
            && summary.contains("(60 lines in the ")
            && summary.ends_with(", against 0.6/hr before the fix merged."),
        "{summary}"
    );
    assert_eq!(
        row.baseline.unwrap_or_default()["logPattern"]["searchText"],
        json!("Connection refused")
    );
    assert_eq!(h.insight_status(refused_insight).await?, "ActionRequired");
    let row = h.fix_row(rare).await?;
    assert_eq!(
        (row.production_status.as_deref(), row.production_summary.as_deref()),
        (
            Some("Unverifiable"),
            Some("The error log pattern appeared 2 times in the 7 days before the fix merged: too rarely to compare after deploy.")
        )
    );
    Ok(())
}

impl Harness {
    /// One gauge point of the checkout service's metric `name` at each of `times`, the i-th
    /// with the attributes `attributes(i)`.
    async fn gauge_points(
        &self,
        name: &str,
        times: &[DateTime<Utc>],
        attributes: impl Fn(usize) -> Value,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let lines: String = times
            .iter()
            .enumerate()
            .map(|(index, time)| {
                format!(
                    "{}\n",
                    json!({
                        "_id": Uuid::new_v4().to_string(),
                        "projectId": self.project_id.to_string(),
                        "primaryEntityId": self.service_id.to_string(),
                        "primaryEntityType": "Service",
                        "name": name,
                        "time": precise(*time),
                        "timeUnixNano": time.timestamp_nanos_opt().unwrap_or_default(),
                        "metricPointType": "Gauge",
                        "value": 1.0,
                        "attributes": attributes(index),
                        "entityKeys": [],
                        "retentionDate": to_the_second(*time + Duration::days(30)),
                        "createdAt": to_the_second(*time),
                    })
                )
            })
            .collect();
        self.clickhouse
            .insert_json_each_row_bytes("MetricItemV3Local", lines.as_bytes())
            .await?;
        Ok(())
    }

    /// A merged fix of the metric insight of `insight_type` with `evidence`, watched for its
    /// metrics.
    async fn metric_fix(
        &self,
        insight_type: &str,
        evidence: Value,
        merged_ago: Duration,
    ) -> Result<(Uuid, Uuid), Box<dyn std::error::Error>> {
        let insight_id = self.insight(insight_type, evidence).await?;
        let run_id = self.run("CodeRequest", None, Some(insight_id)).await?;
        let fix_id = self
            .merged_fix(
                Some(run_id),
                merged_ago,
                Some("MetricHealth"),
                Some(FIX_SHA),
            )
            .await?;
        Ok((fix_id, insight_id))
    }
}

/// A high-cardinality attribute's fix, watched over equal days: its distinct values in the day
/// before the merge against the latest day since the deploy - a day earlier still full of them
/// is not read - fallen by half is verified and resolves the insight.
#[tokio::test]
async fn a_high_cardinality_attributes_fix_is_verified_when_its_latest_day_has_half_the_values(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let (fix_id, insight_id) = h
        .metric_fix(
            "MetricHighCardinality",
            json!({ "metric": {
                "kind": "HighCardinality", "serviceId": h.service_id.to_string(),
                "shape": "Attribute", "metricName": "orders.count", "attributeKey": "user.id",
            } }),
            merged_ago,
        )
        .await?;
    // The day before the merge: 200 points, each of its own user. The week before that is not
    // the baseline's.
    h.gauge_points(
        "orders.count",
        &spread(merged_at, 1, 200),
        |index| json!({ "user.id": format!("user-{index}"), "region": "eu" }),
    )
    .await?;
    h.gauge_points(
        "orders.count",
        &spread(merged_at - Duration::days(1), 5, 300),
        |index| json!({ "user.id": format!("old-{index}") }),
    )
    .await?;
    let deployed_at = merged_at + Duration::hours(1);
    h.change(
        deployed_at,
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;
    // Since the deploy, before the latest day: 300 users still. The latest day: 150 points of
    // 10 users.
    h.gauge_points(
        "orders.count",
        &spread(now - Duration::hours(26), 1, 300),
        |index| json!({ "user.id": format!("late-{index}") }),
    )
    .await?;
    h.gauge_points(
        "orders.count",
        &spread(now, 1, 150),
        |index| json!({ "user.id": format!("user-{}", index % 10) }),
    )
    .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (1, 0), "{report:?}");
    let row = h.fix_row(fix_id).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Verified"),
        "{row:?}"
    );
    let summary = row.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with(
            "Attribute \"user.id\" on metric \"orders.count\" fell from 200 to 10 distinct values in the "
        ) && summary.ends_with(" since version 2.3.2 shipped the fix."),
        "{summary}"
    );
    let baseline = row.baseline.unwrap_or_default();
    let kept = &baseline["metricHealth"];
    assert_eq!(kept["kind"], json!("HighCardinalityAttribute"));
    assert_eq!(kept["metricName"], json!("orders.count"));
    assert_eq!(kept["attributeKey"], json!("user.id"));
    assert_eq!(kept["baselineValue"], json!(200.0));
    assert_eq!(kept["sampleCount"], json!(200.0));
    assert_eq!(kept["insightId"], json!(insight_id.to_string()));
    assert_eq!(h.insight_status(insight_id).await?, "Resolved");
    Ok(())
}

/// A missing request metrics fix, watched by the service's spans: spans arriving since the
/// deploy with no request metric among its metrics is regressed and reopens the insight; a
/// service that handled too little before the merge cannot be told about.
#[tokio::test]
async fn a_missing_request_metrics_fix_is_regressed_while_spans_arrive_without_them() -> TestResult
{
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let service = h.service_id.to_string();
    let (fix_id, insight_id) = h
        .metric_fix(
            "MetricMissingRequestMetrics",
            json!({ "metric": { "kind": "MissingRequestMetrics", "serviceId": service } }),
            merged_ago,
        )
        .await?;
    h.spans("GET /orders", merged_at - Duration::days(2), 150, 0)
        .await?;
    let deployed_at = merged_at + Duration::hours(1);
    h.change(
        deployed_at,
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;
    h.spans("GET /orders", now - Duration::hours(12), 120, 0)
        .await?;
    // A metric since, but no request metric.
    h.gauge_points(
        "process.cpu.utilization",
        &spread(now, 1, 20),
        |_| json!({}),
    )
    .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (1, 0), "{report:?}");
    let row = h.fix_row(fix_id).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Regressed"),
        "{row:?}"
    );
    let summary = row.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with("The service handled 120 spans in the ")
            && summary.ends_with(
                " since version 2.3.2 shipped the fix with no request metrics arriving, so the fix did not emit them."
            ),
        "{summary}"
    );
    assert_eq!(
        row.baseline.unwrap_or_default()["metricHealth"]["sampleCount"],
        json!(150.0)
    );
    assert_eq!(h.insight_status(insight_id).await?, "ActionRequired");
    Ok(())
}

/// An outside pull request registered for a metric check must name what its kind needs, and
/// an insight that is not a metric problem cannot be verified.
#[tokio::test]
async fn a_metric_fix_that_names_nothing_to_measure_cannot_be_verified() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let merged_ago = Duration::days(3);
    let (not_metric, _) = h
        .metric_fix(
            "LogErrorPattern",
            json!({ "metric": { "serviceId": h.service_id.to_string() } }),
            merged_ago,
        )
        .await?;
    let (no_key, _) = h
        .metric_fix(
            "MetricHighCardinality",
            json!({ "metric": {
                "kind": "HighCardinality", "serviceId": h.service_id.to_string(),
                "shape": "Attribute", "metricName": "orders.count",
            } }),
            merged_ago,
        )
        .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (2, 0), "{report:?}");
    let row = h.fix_row(not_metric).await?;
    assert_eq!(
        (
            row.production_status.as_deref(),
            row.production_summary.as_deref()
        ),
        (
            Some("Unverifiable"),
            Some(
                "The insight this fix was opened for is not a metric problem that can be verified."
            )
        )
    );
    let row = h.fix_row(no_key).await?;
    assert_eq!(
        (row.production_status.as_deref(), row.production_summary.as_deref()),
        (
            Some("Unverifiable"),
            Some("The high-cardinality insight names no metric or attribute key to watch in production.")
        )
    );
    Ok(())
}

impl Harness {
    /// A right-sizing fix of the shop's checkout-api workload, linked to the checkout service,
    /// merged `merged_ago` ago.
    async fn cost_fix(&self, merged_ago: Duration) -> Result<Uuid, Box<dyn std::error::Error>> {
        let run_id = self.run("FixCostOptimization", None, None).await?;
        sqlx::query(r#"UPDATE "AIRun" SET "taskContext" = $2 WHERE "_id" = $1"#)
            .bind(run_id)
            .bind(json!({ "costOptimizationFix": {
                "targetKind": "KubernetesWorkload",
                "title": "Right-size checkout-api",
                "request": "Lower checkout-api's CPU request to 1 core.",
                "resourceName": "checkout-api",
                "clusterName": "prod",
                "namespace": "shop",
                "controllerKind": "Deployment",
                "controllerName": "checkout-api",
                "containerName": "api",
                "serviceId": self.service_id.to_string(),
                "sizing": { "currentCpuCores": 2, "recommendedCpuCores": 1 },
                "expectedSavingsPercent": 40,
            } }))
            .execute(&self.pool)
            .await?;
        self.merged_fix(
            Some(run_id),
            merged_ago,
            Some("CostOptimization"),
            Some(FIX_SHA),
        )
        .await
    }

    /// One hour's cost allocation of shop/checkout-api's api container at each of `times`,
    /// requesting `cpu` cores and costing `cost`.
    async fn allocations(
        &self,
        times: &[DateTime<Utc>],
        cpu: f64,
        cost: f64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let lines: String = times
            .iter()
            .map(|time| {
                format!(
                    "{}\n",
                    json!({
                        "_id": Uuid::new_v4().to_string(),
                        "projectId": self.project_id.to_string(),
                        "kubernetesClusterId": "",
                        "clusterName": "prod",
                        "windowStart": precise(*time),
                        "windowEnd": precise(*time + Duration::hours(1)),
                        "namespace": "shop",
                        "controllerKind": "Deployment",
                        "controllerName": "checkout-api",
                        "podName": "checkout-api-7d9f-x2",
                        "containerName": "api",
                        "cpuCoreRequestAverage": cpu,
                        "cpuCost": cost,
                        "ramCost": 0.0,
                        "totalCost": cost,
                        "currency": "USD",
                        "isCostAdjustment": false,
                        "retentionDate": to_the_second(*time + Duration::days(30)),
                        "createdAt": to_the_second(*time),
                    })
                )
            })
            .collect();
        self.clickhouse
            .insert_json_each_row_bytes("KubernetesCostAllocationV1Local", lines.as_bytes())
            .await?;
        Ok(())
    }

    /// A log line of the checkout service's api container saying it was OOMKilled, at each of
    /// `times`.
    async fn oom_killed(&self, times: &[DateTime<Utc>]) -> Result<(), Box<dyn std::error::Error>> {
        let lines: String = times
            .iter()
            .map(|time| {
                format!(
                    "{}\n",
                    json!({
                        "_id": Uuid::new_v4().to_string(),
                        "projectId": self.project_id.to_string(),
                        "primaryEntityId": self.service_id.to_string(),
                        "primaryEntityType": "OpenTelemetry",
                        "time": precise(*time),
                        "timeUnixNano": time.timestamp_nanos_opt().unwrap_or_default(),
                        "severityText": "Error",
                        "body": "Container api in pod checkout-api-7d9f-x2 was OOMKilled",
                        "attributes": {
                            "resource.k8s.namespace.name": "shop",
                            "resource.k8s.container.name": "api",
                        },
                        "retentionDate": to_the_second(*time + Duration::days(30)),
                        "createdAt": to_the_second(*time),
                    })
                )
            })
            .collect();
        self.clickhouse
            .insert_json_each_row_bytes("LogItemV3Local", lines.as_bytes())
            .await?;
        Ok(())
    }
}

/// A right-sizing fix, watched by its workload's cost: cheaper since the deploy by more than
/// the 10% it needs, with no OOMKill and its service's p99 as it was, is verified - its baseline
/// kept as Node keeps it.
#[tokio::test]
async fn a_right_sizing_is_verified_when_its_workload_costs_less_and_nothing_broke() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let fix_id = h.cost_fix(merged_ago).await?;
    // The week before the merge: 48 hours of 2 cores at $1 an hour.
    h.allocations(&spread(merged_at, 7, 48), 2.0, 1.0).await?;
    h.spans("GET /checkout", merged_at - Duration::days(2), 100, 0)
        .await?;
    h.change(
        merged_at + Duration::hours(1),
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;
    // Since: 1 core, at $0.60 an hour; the p99 as it was.
    h.allocations(&spread(now, 2, 24), 1.0, 0.6).await?;
    h.spans("GET /checkout", now - Duration::hours(12), 100, 0)
        .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (1, 0), "{report:?}");
    let row = h.fix_row(fix_id).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Verified"),
        "{row:?}"
    );
    let summary = row.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with("Verified savings for \"shop/checkout-api (api)\": monthly cost fell ")
            && summary.contains(" since version 2.3.2 shipped the right-sizing change, ")
            && summary
                .ends_with(", with zero OOMKills and no CPU throttling or p99 latency regression."),
        "{summary}"
    );
    let baseline = row.baseline.unwrap_or_default();
    let kept = &baseline["costOptimization"];
    assert_eq!(kept["kind"], json!("KubernetesWorkload"));
    assert_eq!(kept["targetName"], json!("checkout-api"));
    assert_eq!(kept["namespace"], json!("shop"));
    assert_eq!(kept["containerName"], json!("api"));
    assert_eq!(kept["serviceId"], json!(h.service_id.to_string()));
    assert_eq!(kept["expectedSavingsPercent"], json!(40.0));
    assert_eq!(kept["costSampleCount"], json!(48.0));
    assert_eq!(kept["baselineCpuRequestCores"], json!(2.0));
    assert_eq!(kept["baselineOomKillCount"], json!(0.0));
    assert_eq!(kept["baselineLatencySpanCount"], json!(100.0));
    // 48 dollars over the week's 168 hours, over a month's 730.
    let monthly = kept["baselineMonthlyCostUsd"].as_f64().unwrap_or_default();
    assert!((monthly - 48.0 * 730.0 / 168.0).abs() < 1e-6, "{monthly}");
    Ok(())
}

/// A cheaper workload that is OOMKilled since the deploy is regressed, its OOMKills told
/// first; a task that carries no right-sizing context cannot be verified.
#[tokio::test]
async fn a_right_sizing_whose_workload_is_oomkilled_is_regressed_and_one_without_a_target_cannot_be_told(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let fix_id = h.cost_fix(merged_ago).await?;
    let bare_run = h.run("FixCostOptimization", None, None).await?;
    let bare = h
        .merged_fix(
            Some(bare_run),
            merged_ago,
            Some("CostOptimization"),
            Some(FIX_SHA),
        )
        .await?;
    h.allocations(&spread(merged_at, 7, 48), 2.0, 1.0).await?;
    h.change(
        merged_at + Duration::hours(1),
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;
    h.allocations(&spread(now, 2, 24), 1.0, 0.6).await?;
    h.oom_killed(&[now - Duration::hours(30), now - Duration::hours(6)])
        .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (2, 0), "{report:?}");
    let row = h.fix_row(fix_id).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Regressed"),
        "{row:?}"
    );
    let summary = row.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with(
            "Reliability guardrail regressed for \"shop/checkout-api (api)\" after version 2.3.2 shipped the right-sizing change: 2 OOMKills observed after deploy (against 0 before merge). (Monthly cost fell "
        ),
        "{summary}"
    );
    let row = h.fix_row(bare).await?;
    assert_eq!(
        (row.production_status.as_deref(), row.production_summary.as_deref()),
        (
            Some("Unverifiable"),
            Some("The task that opened this right-sizing PR carries no cost optimization target context, so realized savings cannot be verified.")
        )
    );
    Ok(())
}

/// A regressed fix, checked with GitHub reached and a cache: its pull request gets the verdict
/// comment once - the verdict, its deploy and the next steps, the repository being private -
/// kept on the fix, and its lane in its repository loses the autonomy it earned, where the
/// Closed Loop page reads it. A public repository's comment only links to the verdict.
#[tokio::test]
async fn a_regressed_fix_is_commented_on_once_and_costs_its_lane_its_autonomy() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let github = FakeGitHub::default();
    let app = Arc::new(github.serve().await?);
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(1_000));
    let merged_ago = Duration::hours(30);
    let merged_at = Utc::now() - merged_ago;
    let exception_id = h.exception("fp-commented").await?;
    let fix_id = h
        .merged_fix(
            Some(h.run("FixException", Some(exception_id), None).await?),
            merged_ago,
            Some("Exception"),
            Some(FIX_SHA),
        )
        .await?;
    h.change(
        merged_at + Duration::hours(1),
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;
    h.occurrences("fp-commented", &[merged_at + Duration::hours(3)])
        .await?;
    let verifier = h
        .verifier()
        .with_github_app(Arc::clone(&app))
        .with_cache(Arc::clone(&cache) as Arc<dyn ou_cache::CacheBackend>)
        .with_atomic_cache(Arc::clone(&cache) as Arc<dyn ou_cache::AtomicCacheBackend>)
        .with_dashboard_url("https://oneuptime.example/dashboard");

    h.verify(&verifier).await?;
    let row = h.fix_row(fix_id).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Regressed"),
        "{row:?}"
    );
    let comments = github.comments();
    assert_eq!(comments.len(), 1, "{comments:?}");
    let (path, body) = &comments[0];
    assert_eq!(path, "/repos/acme/api/issues/41/comments");
    let body = body["body"].as_str().unwrap_or_default();
    assert!(
        body.starts_with(&format!(
            "<!-- oneuptime-fix-production-verdict:{fix_id}:Regressed -->\n\n### OneUptime: Regressed in production\n\nThis pull request regressed in production after version `2.3.2` shipped.\n\n**Summary:** "
        )),
        "{body}"
    );
    assert!(
        body.contains("**Next steps:** Open a one-click Git revert pull request or start a Round-2 fix in OneUptime."),
        "{body}"
    );
    assert!(
        body.contains(&format!(
            "[View verdict in OneUptime](https://oneuptime.example/dashboard/{}/code/tasks/",
            h.project_id
        )),
        "{body}"
    );
    let kept = &row.baseline.unwrap_or_default()["verdictComment"];
    assert_eq!(kept["status"], json!("Regressed"));
    assert_eq!(kept["commentId"], json!(9001));
    assert_eq!(kept["posting"], json!("Review"));
    assert_eq!(
        kept["commentUrl"],
        json!("https://github.com/acme/api/pull/41#issuecomment-9001")
    );
    // The lane, in its repository, demoted where the Closed Loop page reads it.
    let demotion = ou_cache::CacheBackend::get(
        cache.as_ref(),
        &format!(
            "ai-autonomy-regression-demotion-{}:{}:FixException",
            h.project_id, h.repository_id
        ),
    )
    .await?
    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    .unwrap_or_default();
    assert_eq!(demotion["previousLevel"], json!(3));
    assert_eq!(demotion["demotedToLevel"], json!(2));
    assert_eq!(
        demotion["reason"],
        json!("Instantly demoted to Level 2: Auto-PR + CI Self-Repair after production regression on PR #41.")
    );
    assert_eq!(
        demotion["regressedPullRequestId"],
        json!(fix_id.to_string())
    );

    // Checked again: the verdict stands, and nothing more is written.
    h.verify(&verifier).await?;
    assert_eq!(github.comments().len(), 1);

    // A public repository is only told that the verdict is in OneUptime.
    let public = FakeGitHub {
        public: true,
        ..FakeGitHub::default()
    };
    let public_app = Arc::new(public.serve().await?);
    let second = h
        .merged_fix(
            Some(h.run("FixException", Some(exception_id), None).await?),
            merged_ago,
            Some("Exception"),
            Some(FIX_SHA),
        )
        .await?;
    h.verify(&h.verifier().with_github_app(public_app)).await?;
    assert_eq!(
        h.fix_row(second).await?.production_status.as_deref(),
        Some("Regressed")
    );
    let comments = public.comments();
    assert_eq!(comments.len(), 1, "{comments:?}");
    let body = comments[0].1["body"].as_str().unwrap_or_default();
    assert_eq!(
        body,
        format!(
            "<!-- oneuptime-fix-production-verdict:{second} -->\n\n### OneUptime: Production verification complete\n\nProduction verification finished for this pull request. Open OneUptime to see the verdict.\n\n<sub>Production telemetry is not posted on public repositories by default.</sub>"
        )
    );
    Ok(())
}

impl Harness {
    /// The sessions of RUM app `app_id`, one starting at each of `times` through `routes`, the
    /// i-th with `rage_clicks(i)` rage clicks, reporting `app_version`.
    async fn rum_sessions(
        &self,
        app_id: Uuid,
        times: &[DateTime<Utc>],
        routes: &[&str],
        rage_clicks: impl Fn(usize) -> i32,
        app_version: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let routes: Vec<String> = routes
            .iter()
            .map(|route| format!("https://shop.example.com{route}"))
            .collect();
        let lines: String = times
            .iter()
            .enumerate()
            .map(|(index, time)| {
                format!(
                    "{}\n",
                    json!({
                        "_id": Uuid::new_v4().to_string(),
                        "projectId": self.project_id.to_string(),
                        "rumApplicationId": app_id.to_string(),
                        "primaryEntityId": app_id.to_string(),
                        "primaryEntityType": "RealUserMonitor",
                        "sessionId": format!("{app_id}-{}", time.timestamp_nanos_opt().unwrap_or_default()),
                        "startTime": precise(*time),
                        "version": 2,
                        "isFinalized": true,
                        "rageClickCount": rage_clicks(index),
                        "entryUrl": routes.first().cloned().unwrap_or_default(),
                        "routes": routes,
                        "appVersion": app_version,
                        "retentionDate": "2099-01-01 00:00:00",
                        "createdAt": to_the_second(*time),
                    })
                )
            })
            .collect();
        self.clickhouse
            .insert_json_each_row_bytes("RumSessionV1Local", lines.as_bytes())
            .await?;
        Ok(())
    }

    /// One reading of RUM app `app_id`'s Web Vital `name` on `route`, `value` at each of `times`.
    async fn web_vitals(
        &self,
        app_id: Uuid,
        name: &str,
        route: &str,
        times: &[DateTime<Utc>],
        value: f64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let gauge = json!({ "metricPointType": "Gauge", "value": value });
        self.vital_points(app_id, name, route, times, &gauge).await
    }

    /// A data point of that vital, with `columns`, at each of `times`.
    async fn vital_points(
        &self,
        app_id: Uuid,
        name: &str,
        route: &str,
        times: &[DateTime<Utc>],
        columns: &Value,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let lines: String = times
            .iter()
            .map(|time| {
                let mut row = json!({
                    "_id": Uuid::new_v4().to_string(),
                    "projectId": self.project_id.to_string(),
                    "primaryEntityId": app_id.to_string(),
                    "primaryEntityType": "RealUserMonitor",
                    "name": name,
                    "time": precise(*time),
                    "timeUnixNano": time.timestamp_nanos_opt().unwrap_or_default(),
                    "attributes": { "app.route": route },
                    "entityKeys": [],
                    "retentionDate": to_the_second(*time + Duration::days(30)),
                    "createdAt": to_the_second(*time),
                });
                for (column, value) in columns.as_object().into_iter().flatten() {
                    row[column] = value.clone();
                }
                format!("{row}\n")
            })
            .collect();
        self.clickhouse
            .insert_json_each_row_bytes("MetricItemV3Local", lines.as_bytes())
            .await?;
        Ok(())
    }

    /// A session of RUM app `app_id` at `at`, of the person `visitor`, that viewed `pages` in
    /// order, a minute apart.
    async fn product_session(
        &self,
        app_id: Uuid,
        session_id: &str,
        visitor: &str,
        at: DateTime<Utc>,
        pages: &[&str],
    ) -> Result<(), Box<dyn std::error::Error>> {
        let lines: String = pages
            .iter()
            .enumerate()
            .map(|(index, page)| {
                let time = at + Duration::minutes(i64::try_from(index).unwrap_or_default());
                format!(
                    "{}\n",
                    json!({
                        "projectId": self.project_id.to_string(),
                        "rumApplicationId": app_id.to_string(),
                        "kind": "page",
                        "name": page,
                        "time": precise(time),
                        "sessionId": session_id,
                        "visitorId": visitor,
                        "identifiedUserKey": "",
                        "page": page,
                    })
                )
            })
            .collect();
        self.clickhouse
            .insert_json_each_row_bytes("RumProductAnalyticsEventV1Local", lines.as_bytes())
            .await?;
        Ok(())
    }

    /// A saved funnel of RUM app `app_id` from the cart to the checkout, within an hour.
    async fn saved_funnel(&self, app_id: Uuid) -> Result<Uuid, Box<dyn std::error::Error>> {
        sqlx::query(
            r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug",
                   "appIdentifier", "isArchived")
               VALUES ($1, 1, $2, 'storefront-web', $3, 'storefront-web', false)"#,
        )
        .bind(app_id)
        .bind(self.project_id)
        .bind(format!("storefront-web-{app_id}"))
        .execute(&self.pool)
        .await?;
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "RumProductAnalyticsSavedView" ("_id", "version", "projectId",
                   "rumApplicationId", "name", "viewType", "definition")
               VALUES ($1, 1, $2, $3, 'Checkout', 'funnel', $4)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(app_id)
        .bind(json!({
            "steps": [{ "kind": "page", "name": "/cart" }, { "kind": "page", "name": "/checkout" }],
            "windowMs": 3_600_000,
        }))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A merged fix of the RUM insight of `insight_type` with `evidence`, watched for its users.
    async fn rum_fix(
        &self,
        insight_type: &str,
        evidence: Value,
        merged_ago: Duration,
    ) -> Result<(Uuid, Uuid), Box<dyn std::error::Error>> {
        let insight_id = self.insight(insight_type, evidence).await?;
        let run_id = self.run("CodeRequest", None, Some(insight_id)).await?;
        let fix_id = self
            .merged_fix(Some(run_id), merged_ago, Some("RumUx"), Some(FIX_SHA))
            .await?;
        Ok((fix_id, insight_id))
    }
}

/// A frustration fix of a route, watched by its sessions: the day before the merge, every
/// session on the checkout rage-clicked; since the deploy - its version reported by the app, so
/// only its sessions count - one in five does, and other pages' sessions are not read. That is
/// verified and resolves the insight; the baseline keeps Node's keys.
#[tokio::test]
async fn a_frustration_fix_is_verified_when_its_routes_sessions_frustrate_far_less() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let app_id = Uuid::new_v4();
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let (fix_id, insight_id) = h
        .rum_fix(
            "RumFrustrationSpike",
            json!({ "rumFrustration": {
                "rumApplicationId": app_id.to_string(), "rumApplicationName": "storefront-web",
                "route": "/checkout", "dominantSignal": "rageClicks",
            } }),
            merged_ago,
        )
        .await?;
    // The day before the merge: 60 sessions through the checkout, each with 2 rage clicks; and 40
    // on the home page with none, which are not the route's.
    h.rum_sessions(
        app_id,
        &spread(merged_at, 1, 60),
        &["/checkout"],
        |_| 2,
        "2.3.1",
    )
    .await?;
    h.rum_sessions(app_id, &spread(merged_at, 1, 40), &["/"], |_| 0, "2.3.1")
        .await?;
    let deployed_at = merged_at + Duration::hours(1);
    h.change(
        deployed_at,
        None,
        json!({ "vcs.ref.head.revision": FIX_SHA, "service.version": "2.3.2" }),
    )
    .await?;
    // Since the deploy: 50 sessions of the deployed version, one in five rage-clicking once;
    // and 30 of the old one still, all rage-clicking, which are not the fix's.
    h.rum_sessions(
        app_id,
        &spread(now, 1, 50),
        &["/checkout"],
        |index| i32::from(index % 5 == 0),
        "2.3.2",
    )
    .await?;
    h.rum_sessions(app_id, &spread(now, 1, 30), &["/checkout"], |_| 3, "2.3.1")
        .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (1, 0), "{report:?}");
    let row = h.fix_row(fix_id).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Verified"),
        "{row:?}"
    );
    let summary = row.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with(
            "User frustration on \"/checkout\" in \"storefront-web\" dropped from 2.00/session to 0.20/session in the "
        ) && summary.ends_with(" since version 2.3.2 shipped the fix (50 sessions)."),
        "{summary}"
    );
    let baseline = row.baseline.unwrap_or_default();
    let kept = &baseline["rumUx"];
    assert_eq!(kept["kind"], json!("Frustration"));
    assert_eq!(kept["rumApplicationId"], json!(app_id.to_string()));
    assert_eq!(kept["rumApplicationName"], json!("storefront-web"));
    assert_eq!(kept["route"], json!("/checkout"));
    assert_eq!(kept["dominantSignal"], json!("rageClicks"));
    assert_eq!(kept["baselineFrustrationRate"], json!(2.0));
    assert_eq!(kept["baselineSampleCount"], json!(60.0));
    assert_eq!(kept["insightId"], json!(insight_id.to_string()));
    assert_eq!(h.insight_status(insight_id).await?, "Resolved");
    Ok(())
}

/// A Web Vitals fix, watched by the route's p75: still Poor since the deploy, a little better
/// only, is regressed and puts its insight back in front of people. A fix of an app whose users were too few before
/// the merge cannot be told about, at once.
#[tokio::test]
async fn a_web_vitals_fix_still_poor_since_the_deploy_is_regressed_and_a_thin_one_cannot_be_told(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let app_id = Uuid::new_v4();
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let (fix_id, insight_id) = h
        .rum_fix(
            "RumWebVitalsRegression",
            json!({ "rumWebVitals": {
                "rumApplicationId": app_id.to_string(), "rumApplicationName": "storefront-web",
                "route": "/home", "vitalKey": "lcp", "metricName": "web_vital.lcp",
            } }),
            merged_ago,
        )
        .await?;
    // The day before the merge: LCP 4,800 ms, reported under two names; another route's is
    // not read.
    h.web_vitals(
        app_id,
        "web_vital.lcp",
        "/home",
        &spread(merged_at, 1, 30),
        4800.0,
    )
    .await?;
    h.web_vitals(
        app_id,
        "browser.largest_contentful_paint",
        "/home",
        &spread(merged_at, 1, 30),
        4800.0,
    )
    .await?;
    h.web_vitals(
        app_id,
        "web_vital.lcp",
        "/about",
        &spread(merged_at, 1, 30),
        900.0,
    )
    .await?;
    h.change(
        merged_at + Duration::hours(1),
        None,
        json!({ "vcs.ref.head.revision": FIX_SHA }),
    )
    .await?;
    // Since the deploy: 4,600 ms - 4% better, still Poor.
    h.web_vitals(
        app_id,
        "web_vital.lcp",
        "/home",
        &spread(now, 1, 40),
        4600.0,
    )
    .await?;

    // An INP fix whose app had 5 readings the day before the merge.
    let thin_app = Uuid::new_v4();
    let (thin_fix, _) = h
        .rum_fix(
            "RumWebVitalsRegression",
            json!({ "rumWebVitals": {
                "rumApplicationId": thin_app.to_string(), "vitalKey": "inp", "metricName": "web_vital.inp",
            } }),
            merged_ago,
        )
        .await?;
    h.web_vitals(
        thin_app,
        "web_vital.inp",
        "",
        &spread(merged_at, 1, 5),
        700.0,
    )
    .await?;
    // A page that measured one more, and sent it again every minute, makes them six.
    let opened = merged_at - Duration::hours(2);
    let minutes: Vec<DateTime<Utc>> = (1..60)
        .map(|minute| opened + Duration::minutes(minute))
        .collect();
    let measured = json!({
        "metricPointType": "Histogram", "aggregationTemporality": "Cumulative",
        "startTimeUnixNano": opened.timestamp_nanos_opt(),
        "count": 1, "sum": 700.0, "value": 700.0, "min": 700.0, "max": 700.0,
        "explicitBounds": [200.0, 500.0], "bucketCounts": [0, 0, 1],
    });
    h.vital_points(thin_app, "web_vital.inp", "", &minutes, &measured)
        .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (2, 0), "{report:?}");
    let row = h.fix_row(fix_id).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Regressed"),
        "{row:?}"
    );
    let summary = row.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with(
            "P75 LCP on \"/home\" in \"storefront-web\" remained Poor at 4,600\u{a0}ms (vs 4,800\u{a0}ms before merge) in the "
        ) && summary.ends_with(
            " (40 samples), so the fix did not resolve the Web Vital regression."
        ),
        "{summary}"
    );
    let kept = &row.baseline.unwrap_or_default()["rumUx"];
    assert_eq!(kept["vitalKey"], json!("lcp"));
    assert_eq!(kept["vitalName"], json!("web_vital.lcp"));
    assert_eq!(kept["baselineP75"], json!(4800.0));
    assert_eq!(kept["baselineSampleCount"], json!(60.0));
    assert_eq!(h.insight_status(insight_id).await?, "ActionRequired");
    let thin = h.fix_row(thin_fix).await?;
    assert_eq!(
        thin.production_status.as_deref(),
        Some("Unverifiable"),
        "{thin:?}"
    );
    assert_eq!(
        thin.production_summary.as_deref(),
        Some("P75 INP recorded 6 samples in the 24 hours before the fix merged: too few to measure p75 against.")
    );
    Ok(())
}

/// A funnel fix, watched by the sessions that entered its step. Of an inferred step transition:
/// half of them went on before the merge against a healthy 80%, and since the deploy 3 in 4 do -
/// most of the drop recovered - which is verified. Of a saved funnel, read as its Funnels page
/// reads it, each person given the funnel's hour: a quarter went on before the merge, and no more
/// since - which is regressed.
#[tokio::test]
async fn a_funnel_fix_is_verified_once_its_step_recovers_and_regressed_while_it_stays_down(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let (inferred_app, saved_app) = (Uuid::new_v4(), Uuid::new_v4());
    let saved_view = h.saved_funnel(saved_app).await?;
    let now = Utc::now();
    let merged_ago = Duration::days(3);
    let merged_at = now - merged_ago;
    let funnel = |app_id: Uuid, saved_view: Option<Uuid>, healthy: f64| {
        let mut evidence = json!({
            "rumApplicationId": app_id.to_string(), "rumApplicationName": "storefront-web",
            "funnelName": "Checkout", "funnelSource": "inferred-transition", "stepIndex": 1,
            "fromStepKind": "page", "fromStepName": "/cart",
            "toStepKind": "page", "toStepName": "/checkout",
            "baselineConversionRatePercent": healthy,
        });
        if let Some(saved_view) = saved_view {
            evidence["savedViewId"] = json!(saved_view.to_string());
            evidence["funnelSource"] = json!("saved-funnel");
        }
        json!({ "productFunnel": evidence })
    };
    let (inferred_fix, inferred_insight) = h
        .rum_fix(
            "ProductFunnelDrop",
            funnel(inferred_app, None, 80.0),
            merged_ago,
        )
        .await?;
    let (saved_fix, saved_insight) = h
        .rum_fix(
            "ProductFunnelDrop",
            funnel(saved_app, Some(saved_view), 70.0),
            merged_ago,
        )
        .await?;
    // In the hours before the merge, 40 sessions of each app entered the cart: half of the
    // inferred app's went on to the checkout, a quarter of the saved funnel's.
    let before: Vec<DateTime<Utc>> = (0..40)
        .map(|index| merged_at - Duration::hours(2) - Duration::minutes(index * 20))
        .collect();
    for (index, at) in before.iter().enumerate() {
        let to_checkout = |every: usize| -> &[&str] {
            if index % every == 0 {
                &["/cart", "/checkout"]
            } else {
                &["/cart", "/help"]
            }
        };
        h.product_session(
            inferred_app,
            &format!("before-{index}"),
            &format!("a-{index}"),
            *at,
            to_checkout(2),
        )
        .await?;
        h.product_session(
            saved_app,
            &format!("saved-before-{index}"),
            &format!("b-{index}"),
            *at,
            to_checkout(4),
        )
        .await?;
    }
    h.change(
        merged_at + Duration::hours(1),
        None,
        json!({ "vcs.ref.head.revision": FIX_SHA }),
    )
    .await?;
    // Since the deploy, 40 more each: 3 in 4 of the inferred app's went on, still a quarter of the
    // saved funnel's.
    for (index, at) in spread(now - Duration::hours(2), 1, 40).iter().enumerate() {
        let inferred: &[&str] = if index % 4 == 0 {
            &["/cart", "/help"]
        } else {
            &["/cart", "/checkout"]
        };
        let saved: &[&str] = if index % 4 == 0 {
            &["/cart", "/checkout"]
        } else {
            &["/cart", "/help"]
        };
        h.product_session(
            inferred_app,
            &format!("after-{index}"),
            &format!("c-{index}"),
            *at,
            inferred,
        )
        .await?;
        h.product_session(
            saved_app,
            &format!("saved-after-{index}"),
            &format!("d-{index}"),
            *at,
            saved,
        )
        .await?;
    }

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (2, 0), "{report:?}");
    let row = h.fix_row(inferred_fix).await?;
    assert_eq!(
        row.production_status.as_deref(),
        Some("Verified"),
        "{row:?}"
    );
    let summary = row.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with(
            "Funnel conversion \"/cart -> /checkout\" in \"storefront-web\" recovered from 50.0% to 75.0% (prior healthy 80.0%) in the "
        ),
        "{summary}"
    );
    let kept = &row.baseline.unwrap_or_default()["rumUx"];
    assert_eq!(kept["baselineConversionRatePercent"], json!(50.0));
    assert_eq!(kept["priorHealthyConversionRatePercent"], json!(80.0));
    assert_eq!(kept["baselineSampleCount"], json!(40.0));
    assert_eq!(kept["fromStepKind"], json!("page"));
    assert_eq!(h.insight_status(inferred_insight).await?, "Resolved");
    let saved = h.fix_row(saved_fix).await?;
    assert_eq!(
        saved.production_status.as_deref(),
        Some("Regressed"),
        "{saved:?}"
    );
    let summary = saved.production_summary.unwrap_or_default();
    assert!(
        summary.starts_with(
            "Funnel conversion \"/cart -> /checkout\" in \"storefront-web\" stayed depressed at 25.0% in the "
        ) && summary.ends_with(
            " (40 sessions), against 25.0% before merge (prior healthy 70.0%), so the fix did not restore conversion."
        ),
        "{summary}"
    );
    let kept = &saved.baseline.unwrap_or_default()["rumUx"];
    assert_eq!(kept["savedViewId"], json!(saved_view.to_string()));
    assert_eq!(kept["funnelSource"], json!("saved-funnel"));
    assert_eq!(h.insight_status(saved_insight).await?, "ActionRequired");
    Ok(())
}

impl Harness {
    /// Inserts one `SpanItemV3Local` LLM answer span for `service_id`.
    #[allow(clippy::too_many_arguments)]
    async fn llm_answer_span(
        &self,
        service_id: Uuid,
        at: DateTime<Utc>,
        conversation_id: &str,
        model: &str,
        operation: &str,
        milliseconds: i64,
        is_bad: bool,
        cost_usd: f64,
        tokens: i64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let nanos = at.timestamp_nanos_opt().unwrap_or_default();
        let row = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": self.project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "startTime": precise(at),
            "endTime": precise(at + Duration::milliseconds(milliseconds)),
            "startTimeUnixNano": nanos,
            "endTimeUnixNano": nanos + milliseconds * 1_000_000,
            "durationUnixNano": milliseconds * 1_000_000,
            "traceId": Uuid::new_v4().simple().to_string(),
            "spanId": format!("{:016x}", Uuid::new_v4().as_u128() as u64),
            "parentSpanId": "",
            "statusCode": if is_bad { 2 } else { 1 },
            "name": operation,
            "kind": "SPAN_KIND_CLIENT",
            "isRootSpan": false,
            "isLlmSpan": 1,
            "llmCallKind": "answer",
            "llmRequestModel": model,
            "llmResponseModel": model,
            "llmOperation": operation,
            "llmConversationId": conversation_id,
            "llmCost": cost_usd,
            "llmInputTokens": tokens / 2,
            "llmOutputTokens": tokens - (tokens / 2),
            "llmTotalTokens": tokens,
            "llmIssues": if is_bad { json!(["error"]) } else { json!([]) },
            "attributes": {},
            "retentionDate": to_the_second(at + Duration::days(30)),
            "createdAt": to_the_second(at),
        });
        self.clickhouse
            .insert_json_each_row_bytes("SpanItemV3Local", format!("{row}\n").as_bytes())
            .await?;
        Ok(())
    }

    /// Inserts one `SpanItemV3Local` LLM tool call span for `service_id`.
    async fn llm_tool_span(
        &self,
        service_id: Uuid,
        at: DateTime<Utc>,
        conversation_id: &str,
        tool_name: &str,
        args_json: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let nanos = at.timestamp_nanos_opt().unwrap_or_default();
        let row = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": self.project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "startTime": precise(at),
            "endTime": precise(at + Duration::milliseconds(50)),
            "startTimeUnixNano": nanos,
            "endTimeUnixNano": nanos + 50_000_000,
            "durationUnixNano": 50_000_000,
            "traceId": Uuid::new_v4().simple().to_string(),
            "spanId": format!("{:016x}", Uuid::new_v4().as_u128() as u64),
            "parentSpanId": "",
            "statusCode": 1,
            "name": tool_name,
            "kind": "SPAN_KIND_INTERNAL",
            "isRootSpan": false,
            "isLlmSpan": 1,
            "llmCallKind": "tool",
            "llmToolName": tool_name,
            "llmConversationId": conversation_id,
            "attributes": {
                "gen_ai.tool.call.arguments": args_json,
            },
            "retentionDate": to_the_second(at + Duration::days(30)),
            "createdAt": to_the_second(at),
        });
        self.clickhouse
            .insert_json_each_row_bytes("SpanItemV3Local", format!("{row}\n").as_bytes())
            .await?;
        Ok(())
    }

    /// Inserts a second telemetry service for isolating multiple LLM fixes in one test.
    async fn extra_service(&self, name: &str) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(name)
        .bind(format!("{name}-{id}"))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Inserts an `AIRun` with explicit `taskContext` JSON.
    async fn run_with_context(
        &self,
        task_type: &str,
        insight_id: Option<Uuid>,
        task_context: Value,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        let mut run = AiRunRecord::new(
            id.to_string(),
            self.project_id.to_string(),
            "CodeFix",
            "Completed",
        );
        run.code_fix_task_type = Some(task_type.to_string());
        run.triggered_by_ai_insight_id = insight_id.map(|id| id.to_string());
        run.task_context = Some(task_context);
        self.store.create_run(run).await?;
        Ok(id)
    }
}

/// An LLM bad-answer fix (`LlmBadAnswerSpike` insight -> `LlmQuality`):
/// - When bad-answer rate drops from 30% to 5% and p99 latency stays steady, the fix is `Verified`
///   and the originating `AIInsight` resolves.
/// - When bad-answer rate drops from 30% to 5% but p99 latency spikes from 500ms to 2,000ms,
///   the latency non-regression guardrail marks it `Regressed` and reopens the insight.
#[tokio::test]
async fn an_llm_bad_answer_fix_is_verified_when_bad_answers_drop_and_regresses_when_p99_latency_spikes(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let slow_service = h.extra_service("support-bot").await?;
    let now = Utc::now();
    let merged_ago = Duration::hours(36);
    let merged_at = now - merged_ago;
    let deployed_at = merged_at + Duration::hours(1);

    let insight_ok = h
        .insight(
            "LlmBadAnswerSpike",
            json!({
                "llmBadAnswer": {
                    "serviceId": h.service_id.to_string(),
                    "serviceName": "checkout",
                    "model": "gpt-4o",
                    "operationName": "chat",
                }
            }),
        )
        .await?;
    let fix_ok = h
        .merged_fix(
            Some(h.run("CodeRequest", None, Some(insight_ok)).await?),
            merged_ago,
            Some("LlmQuality"),
            Some(FIX_SHA),
        )
        .await?;

    let insight_slow = h
        .insight(
            "LlmBadAnswerSpike",
            json!({
                "llmBadAnswer": {
                    "serviceId": slow_service.to_string(),
                    "serviceName": "support-bot",
                    "model": "gpt-4o",
                    "operationName": "chat",
                }
            }),
        )
        .await?;
    let fix_slow = h
        .merged_fix(
            Some(h.run("CodeRequest", None, Some(insight_slow)).await?),
            merged_ago,
            Some("LlmQuality"),
            Some(FIX_SHA),
        )
        .await?;

    // Before merge: 40 calls each, 12 bad (30%), 500ms latency.
    for i in 0..40_i64 {
        let at = merged_at - Duration::hours(2) - Duration::minutes(i * 10);
        h.llm_answer_span(
            h.service_id,
            at,
            &format!("ok-pre-{i}"),
            "gpt-4o",
            "chat",
            500,
            i < 12,
            0.02,
            400,
        )
        .await?;
        h.llm_answer_span(
            slow_service,
            at,
            &format!("slow-pre-{i}"),
            "gpt-4o",
            "chat",
            500,
            i < 12,
            0.02,
            400,
        )
        .await?;
    }

    h.change(
        deployed_at,
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA }),
    )
    .await?;
    h.change(
        deployed_at,
        Some(slow_service),
        json!({ "vcs.ref.head.revision": FIX_SHA }),
    )
    .await?;

    // After deploy: both drop bad answers to 2/40 (5%), but support-bot spikes p99 to 2,000ms!
    for i in 0..40_i64 {
        let at = deployed_at + Duration::hours(2) + Duration::minutes(i * 10);
        h.llm_answer_span(
            h.service_id,
            at,
            &format!("ok-post-{i}"),
            "gpt-4o",
            "chat",
            520,
            i < 2,
            0.02,
            400,
        )
        .await?;
        h.llm_answer_span(
            slow_service,
            at,
            &format!("slow-post-{i}"),
            "gpt-4o",
            "chat",
            2_000,
            i < 2,
            0.02,
            400,
        )
        .await?;
    }

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (2, 0), "{report:?}");

    let row_ok = h.fix_row(fix_ok).await?;
    assert_eq!(
        row_ok.production_status.as_deref(),
        Some("Verified"),
        "{row_ok:?}"
    );
    assert_eq!(h.insight_status(insight_ok).await?, "Resolved");
    assert_eq!(
        row_ok.baseline.unwrap_or_default()["llmQuality"]["kind"],
        json!("BadAnswerRate")
    );

    let row_slow = h.fix_row(fix_slow).await?;
    assert_eq!(
        row_slow.production_status.as_deref(),
        Some("Regressed"),
        "{row_slow:?}"
    );
    let slow_summary = row_slow.production_summary.unwrap_or_default();
    assert!(
        slow_summary.contains("p99 latency"),
        "expected p99 latency guardrail in summary: {slow_summary}"
    );
    assert_eq!(h.insight_status(insight_slow).await?, "ActionRequired");
    Ok(())
}

/// Tests `FixLlmQuality` (`taskContext.llmQualityFix`) for a tool loop (verified when loops drop
/// to 0%), and `LlmCostRegression` (regressed when cost drops 60% by breaking answer quality).
#[tokio::test]
async fn an_llm_tool_loop_fix_is_verified_and_cost_fix_regresses_when_quality_drops() -> TestResult
{
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let cost_service = h.extra_service("billing-ai").await?;
    let now = Utc::now();
    let merged_ago = Duration::hours(36);
    let merged_at = now - merged_ago;
    let deployed_at = merged_at + Duration::hours(1);

    // Fix 1: FixLlmQuality with taskContext.llmQualityFix for repeated tool loops.
    let loop_insight = h
        .insight(
            "LlmToolLoop",
            json!({
                "llmToolLoop": {
                    "serviceId": h.service_id.to_string(),
                    "serviceName": "checkout",
                    "loopedToolName": "search_docs",
                }
            }),
        )
        .await?;
    let loop_run = h
        .run_with_context(
            "FixLlmQuality",
            Some(loop_insight),
            json!({
                "llmQualityFix": {
                    "privacyRedacted": true,
                    "primaryFailureMode": "tool_loop",
                    "request": "Add loop guard around search_docs tool calls",
                    "serviceId": h.service_id.to_string(),
                    "serviceName": "checkout",
                    "primaryInsightId": loop_insight.to_string(),
                    "insightIds": [loop_insight.to_string()],
                    "clusters": [{
                        "clusterId": "c1",
                        "failureMode": "tool_loop",
                        "insightType": "LlmToolLoop",
                        "loopedToolName": "search_docs",
                        "toolLoopMode": "repeated_tool",
                    }],
                }
            }),
        )
        .await?;
    let fix_loop = h
        .merged_fix(
            Some(loop_run),
            merged_ago,
            Some("LlmQuality"),
            Some(FIX_SHA),
        )
        .await?;

    // Fix 2: CodeRequest from LlmCostRegression insight.
    let cost_insight = h
        .insight(
            "LlmCostRegression",
            json!({
                "llmCostRegression": {
                    "serviceId": cost_service.to_string(),
                    "serviceName": "billing-ai",
                    "model": "gpt-4o",
                    "operationName": "chat",
                }
            }),
        )
        .await?;
    let fix_cost = h
        .merged_fix(
            Some(h.run("CodeRequest", None, Some(cost_insight)).await?),
            merged_ago,
            Some("LlmQuality"),
            Some(FIX_SHA),
        )
        .await?;

    // Pre-merge tool loops: 15 conversations, 10 of them repeat search_docs 5 times with identical args.
    for conv in 0..15_i64 {
        let base = merged_at - Duration::hours(2) - Duration::minutes(conv * 15);
        let conv_id = format!("loop-pre-{conv}");
        h.llm_answer_span(
            h.service_id,
            base,
            &conv_id,
            "gpt-4o",
            "chat",
            300,
            false,
            0.01,
            200,
        )
        .await?;
        let repeats = if conv < 10 { 5 } else { 1 };
        for step in 0..repeats {
            h.llm_tool_span(
                h.service_id,
                base + Duration::seconds(step + 1),
                &conv_id,
                "search_docs",
                r#"{"query":"pricing"}"#,
            )
            .await?;
        }
    }

    // Pre-merge cost: 40 calls at $0.10/call, 1 bad answer (2.5%).
    for i in 0..40_i64 {
        let at = merged_at - Duration::hours(2) - Duration::minutes(i * 10);
        h.llm_answer_span(
            cost_service,
            at,
            &format!("cost-pre-{i}"),
            "gpt-4o",
            "chat",
            400,
            i == 0,
            0.10,
            1_000,
        )
        .await?;
    }

    h.change(
        deployed_at,
        Some(h.service_id),
        json!({ "vcs.ref.head.revision": FIX_SHA }),
    )
    .await?;
    h.change(
        deployed_at,
        Some(cost_service),
        json!({ "vcs.ref.head.revision": FIX_SHA }),
    )
    .await?;

    // Post-deploy tool loops: 15 conversations, 0 repeated loops (1 tool call each).
    for conv in 0..15_i64 {
        let base = deployed_at + Duration::hours(2) + Duration::minutes(conv * 15);
        let conv_id = format!("loop-post-{conv}");
        h.llm_answer_span(
            h.service_id,
            base,
            &conv_id,
            "gpt-4o",
            "chat",
            300,
            false,
            0.01,
            200,
        )
        .await?;
        h.llm_tool_span(
            h.service_id,
            base + Duration::seconds(1),
            &conv_id,
            "search_docs",
            r#"{"query":"pricing"}"#,
        )
        .await?;
    }

    // Post-deploy cost: 40 calls at $0.04/call (60% cheaper!), BUT 8 bad answers (20% -> quality guardrail trips!).
    for i in 0..40_i64 {
        let at = deployed_at + Duration::hours(2) + Duration::minutes(i * 10);
        h.llm_answer_span(
            cost_service,
            at,
            &format!("cost-post-{i}"),
            "gpt-4o",
            "chat",
            400,
            i < 8,
            0.04,
            400,
        )
        .await?;
    }

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (2, 0), "{report:?}");

    let row_loop = h.fix_row(fix_loop).await?;
    assert_eq!(
        row_loop.production_status.as_deref(),
        Some("Verified"),
        "{row_loop:?}"
    );
    assert_eq!(h.insight_status(loop_insight).await?, "Resolved");

    let row_cost = h.fix_row(fix_cost).await?;
    assert_eq!(
        row_cost.production_status.as_deref(),
        Some("Regressed"),
        "{row_cost:?}"
    );
    let cost_summary = row_cost.production_summary.unwrap_or_default();
    assert!(
        cost_summary.contains("bad-answer rate"),
        "expected quality guardrail in cost fix summary: {cost_summary}"
    );
    assert_eq!(h.insight_status(cost_insight).await?, "ActionRequired");
    Ok(())
}

/// Fail-closed privacy guard: when `LlmObservabilityConnection` restricts a company tool's
/// conversations for the service, automated post-deploy `LlmQuality` verification skips it as
/// `Unverifiable` without reading or resolving the insight.
#[tokio::test]
async fn an_llm_quality_fix_skips_services_with_restricted_conversations() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    sqlx::query(
        r#"INSERT INTO "LlmObservabilityConnection"
               ("_id", "version", "projectId", "name", "provider", "secrets", "serviceId", "conversationReaders")
           VALUES ($1, 1, $2, 'Claude Enterprise', 'claude-enterprise', '{}', $3, 'owners')"#,
    )
    .bind(Uuid::new_v4())
    .bind(h.project_id)
    .bind(h.service_id)
    .execute(&h.pool)
    .await?;

    let insight = h
        .insight(
            "LlmBadAnswerSpike",
            json!({
                "llmBadAnswer": {
                    "serviceId": h.service_id.to_string(),
                    "serviceName": "checkout",
                    "model": "claude-sonnet-4-5",
                }
            }),
        )
        .await?;
    let fix_id = h
        .merged_fix(
            Some(h.run("CodeRequest", None, Some(insight)).await?),
            Duration::hours(36),
            Some("LlmQuality"),
            Some(FIX_SHA),
        )
        .await?;

    let report = h.verify(&h.verifier()).await?;
    assert_eq!((report.checked, report.failed), (1, 0), "{report:?}");
    let row = h.fix_row(fix_id).await?;
    assert_eq!(row.production_status.as_deref(), Some("Unverifiable"));
    assert_eq!(
        row.production_summary.as_deref(),
        Some("This service's AI conversations are restricted, so automated post-deploy LLM quality verification was skipped.")
    );
    assert_eq!(h.insight_status(insight).await?, "FixOpened");
    Ok(())
}
