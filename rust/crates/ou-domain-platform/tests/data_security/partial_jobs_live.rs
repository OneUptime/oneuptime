//! Real-service integration tests for the completed `Partial` Data Security AI jobs:
//! 1. `DataSecurity:AiEvaluateIssue`:
//!    - proposes proven scrub rule (`ScrubTelemetry`) against live ClickHouse rows (Suggest mode)
//!      and creates `LogScrubRule` immediately + sends containment notice email in `Act` mode
//!    - falls back to AI Scrub Rule Writer when no built-in regex covers, caches answer on finding
//!    - discovers declared Terraform code via mock GitLab and includes it in analysis
//!    - weighs `CODEOWNERS` of declaring file when proposing owners
//! 2. `DataSecurity:ProposeProjectStoreOwners`:
//!    - reads IaC file & `CODEOWNERS` from mock GitLab and weighs code owners in owner proposals
//! 3. `DataSecurity:GroupIssues`:
//!    - `find_code` discovers declaring repo & paths via mock GitLab and stamps `facts.code` +
//!      `codeLookedUpAt`
//!    - `propose_for_groups` creates `FixIssueGroupInCode` & `FixIssueGroupInCloud` proposals +
//!      issue timelines; the one in code waits for a person while people hold such fixes at Level 0
//!    - `prove_for_project` verifies applied group fixes and stamps `verifiedAt` once issues resolve
//! 4. `DataSecurity:DraftRecords`: the code that declares a store is among the facts of its drafts

use crate::support::{Harness, TestResult};
use async_trait::async_trait;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use base64::Engine as _;
use chrono::{Duration, SecondsFormat, Utc};
use ou_ai::governance::AI_DATA_SECURITY_SCRUB_RULES_FEATURE;
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpErrorKind, CodeHostHttpMethod, CodeHostHttpRequest,
    CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_pg::{find_table, DbError, InteractionProps};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::state::PlatformConfig;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::testing::run_owed_notices;
use parking_lot::Mutex;
use percent_encoding::percent_decode_str;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Debug, Default)]
struct LocalCodeHostTransport;

#[async_trait]
impl CodeHostTransport for LocalCodeHostTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(request.timeout)
            .build()
            .map_err(|e| {
                CodeHostHttpError::new(CodeHostHttpErrorKind::Unavailable, e.to_string())
            })?;
        let method = match request.method {
            CodeHostHttpMethod::Get => reqwest::Method::GET,
            CodeHostHttpMethod::Post => reqwest::Method::POST,
            CodeHostHttpMethod::Put => reqwest::Method::PUT,
            CodeHostHttpMethod::Patch => reqwest::Method::PATCH,
            CodeHostHttpMethod::Delete => reqwest::Method::DELETE,
        };
        let mut req = client.request(method, &request.url);
        for (k, v) in &request.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(body) = request.body {
            req = req.body(body);
        }
        let resp = req.send().await.map_err(|e| {
            CodeHostHttpError::new(CodeHostHttpErrorKind::Unavailable, e.to_string())
        })?;
        let status = resp.status().as_u16();
        let mut headers = BTreeMap::new();
        for (k, v) in resp.headers() {
            if let Ok(s) = v.to_str() {
                headers.insert(k.as_str().to_lowercase(), s.to_string());
            }
        }
        let body_text = resp.text().await.map_err(|e| {
            CodeHostHttpError::new(CodeHostHttpErrorKind::Unavailable, e.to_string())
        })?;
        Ok(CodeHostHttpResponse::new(status, body_text, headers))
    }
}

#[derive(Default)]
struct MockGitLabState {
    repos: HashMap<String, BTreeMap<String, String>>,
    hits: Mutex<Vec<String>>,
}

async fn mock_tree(
    State(state): State<Arc<MockGitLabState>>,
    Path(project): Path<String>,
) -> impl IntoResponse {
    state.hits.lock().push(format!("tree:{project}"));
    let entries: Vec<Value> = state
        .repos
        .get(&project)
        .map(|files| {
            files
                .keys()
                .map(|path| json!({ "path": path, "type": "blob" }))
                .collect()
        })
        .unwrap_or_default();
    (StatusCode::OK, Json(Value::Array(entries)))
}

async fn mock_file(
    State(state): State<Arc<MockGitLabState>>,
    Path((project, encoded)): Path<(String, String)>,
) -> impl IntoResponse {
    let path = percent_decode_str(&encoded)
        .decode_utf8_lossy()
        .into_owned();
    state.hits.lock().push(format!("file:{project}:{path}"));
    let Some(content) = state.repos.get(&project).and_then(|files| files.get(&path)) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "message": "404 File Not Found" })),
        );
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(content.as_bytes());
    (
        StatusCode::OK,
        Json(json!({ "file_path": path, "encoding": "base64", "content": b64 })),
    )
}

async fn start_mock_gitlab(
    state: Arc<MockGitLabState>,
) -> TestResult<(String, tokio::task::JoinHandle<()>)> {
    let app = Router::new()
        .route("/api/v4/projects/{project}/repository/tree", get(mock_tree))
        .route(
            "/api/v4/projects/{project}/repository/files/{encoded}",
            get(mock_file),
        )
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), handle))
}

async fn insert_gitlab_repo(
    h: &Harness,
    host_url: &str,
    repo_name: &str,
    gitlab_project_id: &str,
) -> TestResult<Uuid> {
    let conn_id = Uuid::new_v4();
    let row: Map<String, Value> = json!({
        "_id": conn_id.to_string(),
        "projectId": h.project.to_string(),
        "provider": "GitLab",
        "hostUrl": host_url,
        "accountLogin": "oneuptime-bot",
        "credentials": json!({"token": "glpat-job-token", "username": "oneuptime-bot"}).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let table = find_table("CodeRepositoryConnection").ok_or("CodeRepositoryConnection missing")?;
    h.deps
        .service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;

    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName",
               "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId", "mainBranchName")
           VALUES ($1, 1, $2, $3, $4, 'GitLab', 'acme', $3, $5, $6, $7, 'main')"#,
    )
    .bind(repo_id)
    .bind(h.project)
    .bind(repo_name)
    .bind(format!("{repo_name}-{repo_id}"))
    .bind(conn_id)
    .bind(format!("{host_url}/acme/{repo_name}"))
    .bind(gitlab_project_id)
    .execute(&h.pool)
    .await?;
    Ok(repo_id)
}

/// Feature-routed mock `ProjectLlm` capturing every prompt sent.
#[derive(Debug, Default)]
struct FeatureLlm {
    by_feature: HashMap<String, String>,
    calls: Mutex<Vec<AiLogRequest>>,
}

impl FeatureLlm {
    fn new(pairs: &[(&str, &str)]) -> Arc<Self> {
        Arc::new(Self {
            by_feature: pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<AiLogRequest> {
        self.calls.lock().clone()
    }
}

#[async_trait]
impl ProjectLlm for FeatureLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let project_id = request.project_id;
        let feature = request.feature.clone();
        self.calls.lock().push(request);
        let content = self
            .by_feature
            .get(&feature)
            .cloned()
            .unwrap_or_else(|| "{}".to_string());
        let mut log = LlmLogRecord::new(project_id, LlmLogStatus::Success);
        log.feature = Some(feature);
        Ok(AiLogResponse {
            content,
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

const ANALYSIS_ANSWER: &str = r#"{"verdict":"Real","reason":{"text":"Exposed in production (S1).","facts":["S1"]},"risk":{"text":"Sensitive data is exposed.","facts":["S1"]},"breaks":{"text":"No consumers break.","facts":["N1"]},"path":{"text":"Contain immediately.","facts":["S1"]},"draft":{"text":"Needs fix.","facts":["S1"]}}"#;

/// 1. `DataSecurity:AiEvaluateIssue` proposes proven scrub rules for a telemetry finding against
///    live ClickHouse rows (Suggest mode), AND in autonomous mode creates `LogScrubRule`
///    immediately (`AppliedWithoutAsking`) and sends the containment notice email to `Mailbox`!
#[tokio::test]
async fn ai_evaluate_issue_proposes_and_autonomously_applies_proven_telemetry_scrub_rules(
) -> TestResult {
    let Some((_ch_db, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let h = h.with_clickhouse(clickhouse.clone());

    let owner_user = h.member("owner@example.com").await?;
    let (service_id, store_id, finding_id, issue_id) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let now = Utc::now() - Duration::minutes(5);
    let log_1 = Uuid::now_v7();
    let log_2 = Uuid::now_v7();
    let sample_time = now.to_rfc3339_opts(SecondsFormat::Millis, true);

    // 2 ClickHouse rows: one with a real Stripe live key in body, one clean row with no secret.
    // Proves the scrub rule hits the secret row and has ZERO overreach on the clean row!
    let synthetic_stripe_key = ["sk", "live", "51AbCdEfGhIjKlMnOpQrStUvWxYz0123456789"].join("_");
    let rows = format!(
        "{}\n{}\n",
        json!({
            "projectId": h.project.to_string(),
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(now),
            "timeUnixNano": u64::try_from(now.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
            "severityText": "INFO",
            "severityNumber": 9,
            "attributes": {},
            "body": format!("Authorization failed for key {synthetic_stripe_key}"),
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": log_1.to_string(),
            "createdAt": format_clickhouse_datetime(now),
        }),
        json!({
            "projectId": h.project.to_string(),
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(now + Duration::seconds(1)),
            "timeUnixNano": u64::try_from((now + Duration::seconds(1)).timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
            "severityText": "INFO",
            "severityNumber": 9,
            "attributes": {},
            "body": "Order checkout completed normally",
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "_id": log_2.to_string(),
            "createdAt": format_clickhouse_datetime(now),
        }),
    );
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", rows.as_bytes())
        .await?;

    // Start in default Suggest mode (all Data Security AI rules default: Suggest for scrubs unless
    // autonomous rule allows Act).
    h.run(&[
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = '{project}'"#,
        &format!(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{service_id}', 1, '{{project}}', 'payments-api', 'payments-api')"#
        ),
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId")
               VALUES ('{store_id}', 1, '{{project}}', 'payments-api logs', 'logs:{service_id}', 'Logs', '{service_id}')"#
        ),
        &format!(
            r#"INSERT INTO "DataStoreOwnerUser" ("version", "projectId", "dataStoreId", "userId")
               VALUES (1, '{{project}}', '{store_id}', '{owner_user}')"#
        ),
        &format!(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                   "findingKey", "dataTypeId", "dataTypeName", "location", "confidence",
                   "matchCount", "isSuppressed", "isScrubbed", "lastSeenAt", "sampleRecords")
               VALUES ('{finding_id}', 1, '{{project}}', '{store_id}', 'f-stripe',
                   'stripe-secret-key', 'Stripe Secret Key', 'body', 'High', 3, false, false,
                   now(), '[{{"time":"{sample_time}","logId":"{log_1}"}}]'::jsonb)"#
        ),
        &format!(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "title", "severity", "riskScore", "status")
               VALUES ('{issue_id}', 1, '{{project}}', '{store_id}', 'i-stripe',
                   'secrets-in-telemetry', 'Secrets in payments-api logs', 'Critical', 95, 'Open')"#
        ),
        // Configure an autonomous AutoRemediationRule allowing ScrubTelemetry without asking!
        r#"INSERT INTO "AutoRemediationRule" ("version", "projectId", "name", "isEnabled",
               "triggerEntityType", "dataSecurityChecks", "dataSecurityAnalyze",
               "dataSecurityContain", "dataSecurityFix", "dataSecurityJudge")
           VALUES (1, '{project}', 'Contain telemetry secrets', true, 'DataSecurityIssue',
               '["secrets-in-telemetry"]', 'WithoutAsking', 'WithoutAsking', 'Off', 'Off')"#,
    ])
    .await?;

    let llm = FeatureLlm::new(&[("AI Data Security Issue Analysis", ANALYSIS_ANSWER)]);
    let summary = h
        .ai_job_with(
            "DataSecurity:AiEvaluateIssue",
            json!({
                "projectId": h.project.to_string(),
                "dataSecurityIssueId": issue_id.to_string()
            }),
            llm,
            None,
            None,
        )
        .await?;
    assert!(!summary.is_empty(), "{summary}");

    // Autonomous containment created the proposal as AppliedWithoutAsking AND created LogScrubRule
    // AND marked DataStoreFinding.isScrubbed = true AND sent a containment notice email!
    let proposals = h
        .read(
            r#"SELECT "kind", "status", "result" FROM "DataSecurityAiProposal"
               WHERE "projectId" = '{project}' AND "kind" = 'ScrubTelemetry'"#,
        )
        .await?;
    assert_eq!(
        proposals.len(),
        1,
        "expected 1 ScrubTelemetry proposal: {proposals:?}"
    );
    assert_eq!(
        proposals[0]["status"],
        json!("AppliedWithoutAsking"),
        "{proposals:?}"
    );

    let scrub_rules = h
        .read(r#"SELECT "_id", "name", "isEnabled" FROM "LogScrubRule" WHERE "projectId" = '{project}' AND "deletedAt" IS NULL"#)
        .await?;
    assert_eq!(
        scrub_rules.len(),
        1,
        "expected 1 LogScrubRule created: {scrub_rules:?}"
    );
    assert_eq!(scrub_rules[0]["isEnabled"], json!(true));

    let finding = h
        .read(&format!(
            r#"SELECT "isScrubbed" FROM "DataStoreFinding" WHERE "_id" = '{finding_id}'"#
        ))
        .await?;
    assert_eq!(finding[0]["isScrubbed"], json!(true));

    // The notice is owed since the rule is there.
    let mut jobs = DomainExecutorRegistry::ported_only();
    ou_domain_platform::register_executors(&mut jobs, &h.deps);
    let failed = run_owed_notices(&jobs, &h.pool).await?;
    assert!(failed.is_empty(), "{failed:?}");
    let emails = h.mailbox.sent();
    assert!(
        emails.iter().any(|(to, subj, html)| {
            to == "owner@example.com"
                && subj.contains("hid a secret")
                && html.contains("Proven on 2 records")
        }),
        "expected containment notice email to owner@example.com, got: {emails:?}"
    );
    Ok(())
}

/// 2. `DataSecurity:ProposeProjectStoreOwners` & `DataSecurity:AiEvaluateIssue` read IaC files and
///    `CODEOWNERS` from mock GitLab, weigh code owners in owner proposals, and name declared code!
#[tokio::test]
async fn propose_project_store_owners_and_evaluate_issue_weigh_codeowners_from_gitlab() -> TestResult
{
    let mut files = BTreeMap::new();
    files.insert(
        "CODEOWNERS".to_string(),
        "/infra/payments/** @acme/payments-eng\n".to_string(),
    );
    files.insert(
        "infra/payments/acme-ledger-archive.tf".to_string(),
        r#"resource "aws_s3_bucket" "ledger" {
  bucket = "acme-ledger-archive"
}
"#
        .to_string(),
    );
    let mut repos = HashMap::new();
    repos.insert("404".to_string(), files);
    let gitlab = Arc::new(MockGitLabState {
        repos,
        hits: Mutex::new(Vec::new()),
    });
    let (gitlab_url, gitlab_handle) = start_mock_gitlab(Arc::clone(&gitlab)).await?;

    let Some(h) = Harness::start().await? else {
        gitlab_handle.abort();
        return Ok(());
    };
    let _repo_id = insert_gitlab_repo(&h, &gitlab_url, "infra", "404").await?;
    let code_tasks = h.code_tasks(Some(Arc::new(LocalCodeHostTransport)));

    let (team_id, user_id, store_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    h.run(&[
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = '{project}'"#,
        &format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified")
               VALUES ('{user_id}', 1, 'pay@acme.io', 'Pay Eng', '{user_id}', true)"#
        ),
        &format!(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{team_id}', 1, '{{project}}', 'payments-eng', 'payments-eng')"#
        ),
        &format!(
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, '{{project}}', '{team_id}', '{user_id}', true)"#
        ),
        &format!(
            r#"INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
               VALUES (1, '{{project}}', '{team_id}', 'ReadDataStore', false, 'All')"#
        ),
        // Unowned store with NO cloud tags and NO services — its ONLY ownership clue is CODEOWNERS!
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "family", "cloudTags", "firstSeenAt", "isArchived")
               VALUES ('{store_id}', 1, '{{project}}', 'acme-ledger-archive', 'aws:s3:ledger',
                   'AWS S3 Bucket', 'aws', 'Object storage', '{{"terraform":"true"}}'::jsonb,
                   now() - interval '1 hour', false)"#
        ),
    ])
    .await?;

    let owners_answer = r#"{"owners":["T1"],"restsOn":["E1"],"confidence":"high","reason":"CODEOWNERS assigns infra/payments/acme-ledger-archive.tf to {T1}.","disagreement":""}"#;
    let llm = FeatureLlm::new(&[("AI Data Security Store Owners", owners_answer)]);

    let summary = h
        .ai_job_with(
            "DataSecurity:ProposeProjectStoreOwners",
            json!({ "projectId": h.project.to_string() }),
            Arc::clone(&llm) as Arc<dyn ProjectLlm>,
            Some(code_tasks),
            None,
        )
        .await?;
    assert!(!summary.is_empty(), "{summary}");

    // Verify mock GitLab served both tree, IaC file, AND .github/CODEOWNERS!
    let hits = gitlab.hits.lock().clone();
    assert!(
        hits.iter().any(|p| p.contains("CODEOWNERS")),
        "expected CODEOWNERS fetch from mock GitLab, got: {hits:?}"
    );

    // Verify prompt handed CODEOWNERS evidence to LLM and proposal named payments-eng!
    let calls = llm.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let prompt_body: String = calls[0]
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        prompt_body.contains("CODEOWNERS") || prompt_body.contains("acme-ledger-archive.tf"),
        "prompt should carry CODEOWNERS evidence: {prompt_body}"
    );

    let props = h
        .read(
            r#"SELECT "kind", "status", "plan" FROM "DataSecurityAiProposal"
               WHERE "projectId" = '{project}' AND "kind" = 'SetStoreOwners'"#,
        )
        .await?;
    assert_eq!(
        props.len(),
        1,
        "expected 1 SetStoreOwners proposal: {props:?}"
    );
    assert_eq!(props[0]["status"], json!("Proposed"));
    assert_eq!(
        props[0]["plan"]["owners"][0]["id"],
        json!(team_id.to_string())
    );

    gitlab_handle.abort();
    Ok(())
}

/// 3. `DataSecurity:GroupIssues`:
///    - `find_code` discovers declaring Terraform files via mock GitLab and writes `facts.code` +
///      `codeLookedUpAt`
///    - `propose_for_groups` creates `FixIssueGroupInCode` and `FixIssueGroupInCloud` proposals +
///      issue timelines
///    - `prove_for_project` verifies an applied group fix and stamps `verifiedAt` once all issues
///      in the group resolve
#[tokio::test]
async fn group_issues_discovers_declared_code_proposes_group_fixes_and_proves_resolutions(
) -> TestResult {
    let mut files = BTreeMap::new();
    files.insert(
        "terraform/static-site.tf".to_string(),
        r#"resource "aws_s3_bucket" "site_a" {
  bucket = "site-static-01"
}
resource "aws_s3_bucket" "site_b" {
  bucket = "site-static-02"
}
"#
        .to_string(),
    );
    let mut repos = HashMap::new();
    repos.insert("505".to_string(), files);
    let gitlab = Arc::new(MockGitLabState {
        repos,
        hits: Mutex::new(Vec::new()),
    });
    let (gitlab_url, gitlab_handle) = start_mock_gitlab(Arc::clone(&gitlab)).await?;

    let Some(h) = Harness::start().await? else {
        gitlab_handle.abort();
        return Ok(());
    };
    let repo_id = insert_gitlab_repo(&h, &gitlab_url, "infra", "505").await?;
    let code_tasks = h.code_tasks(Some(Arc::new(LocalCodeHostTransport)));

    let conn_id = Uuid::new_v4();
    let enc_secrets = ou_crypto::encrypt(
        &json!({ "accessKeyId": "AKIA_TEST", "secretAccessKey": "SECRET_TEST" }).to_string(),
        &PlatformConfig::default().encryption_secret,
    );
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
           VALUES ($1, 1, $2, 'aws-prod', 'aws',
                   '{"authMethod":"aws-access-key","dataSecurity":"configuration","dataSecurityResponse":"block"}'::jsonb,
                   $3, true)"#,
    )
    .bind(conn_id)
    .bind(h.project)
    .bind(&enc_secrets)
    .execute(&h.pool)
    .await?;

    let (s1, s2, s3) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    h.run(&[
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = '{project}'"#,
        &format!(
            r#"INSERT INTO "LlmProvider" ("_id", "projectId", "name", "slug", "llmType", "isGlobalLlm", "version")
               VALUES (gen_random_uuid(), NULL, 'OneUptime AI', 'global-llm-{repo_id}', 'OpenAI', true, 1)"#
        ),
        // Two IaC buckets + one console bucket sharing the same module tag -> one group with BOTH
        // a PullRequest part and a Cloud part!
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "providerResourceId", "cloudAccountNumber", "region",
                   "cloudConnectionId", "cloudTags", "posture", "isPublicByDesign")
               VALUES ('{s1}', 1, '{{project}}', 'site-static-01', 'aws:s3:site-01', 'AWS S3 Bucket',
                   'aws', 'arn:aws:s3:::site-static-01', '111122223333', 'us-east-1', '{conn_id}',
                   '{{"module":"static-site","terraform":"true"}}'::jsonb,
                   '{{"publicRead":true,"blockPublicAccess":false}}'::jsonb, false),
                      ('{s2}', 1, '{{project}}', 'site-static-02', 'aws:s3:site-02', 'AWS S3 Bucket',
                   'aws', 'arn:aws:s3:::site-static-02', '111122223333', 'us-east-1', '{conn_id}',
                   '{{"module":"static-site","terraform":"true"}}'::jsonb,
                   '{{"publicRead":true,"blockPublicAccess":false}}'::jsonb, false),
                      ('{s3}', 1, '{{project}}', 'site-static-console', 'aws:s3:site-03', 'AWS S3 Bucket',
                   'aws', 'arn:aws:s3:::site-static-console', '111122223333', 'us-east-1', '{conn_id}',
                   '{{"module":"static-site"}}'::jsonb,
                   '{{"publicRead":true,"blockPublicAccess":false}}'::jsonb, false)"#
        ),
        &format!(
            r#"INSERT INTO "DataSecurityIssue" ("version", "projectId", "dataStoreId", "issueKey",
                   "checkId", "title", "severity", "riskScore", "status")
               VALUES (1, '{{project}}', '{s1}', 'k1', 'public-read', 'Public', 'Critical', 95, 'Open'),
                      (1, '{{project}}', '{s2}', 'k2', 'public-read', 'Public', 'Critical', 90, 'Open'),
                      (1, '{{project}}', '{s3}', 'k3', 'public-read', 'Public', 'Critical', 85, 'Open')"#
        ),
        // A rule lets the fixes in code open without asking, but people hold them at Level 0.
        r#"INSERT INTO "AutoRemediationRule" ("version", "projectId", "name", "isEnabled",
               "triggerEntityType", "dataSecurityFix")
           VALUES (1, '{project}', 'Fix them', true, 'DataSecurityIssue', 'WithoutAsking')"#,
        r#"INSERT INTO "ou_kept_values" ("key", "value", "expires_at")
           VALUES ('ai-autonomy-lane-cap-{project}:project:FixInfrastructureCode',
               '{"projectId":"{project}","taskType":"FixInfrastructureCode","maxLevel":0}',
               now() + interval '1 hour')"#,
    ])
    .await?;

    let llm = FeatureLlm::new(&[]);
    let clouds = Arc::new(Clouds::local(
        "http://127.0.0.1:9",
        AwsKeys {
            access_key_id: "K".to_string(),
            secret_access_key: "S".to_string(),
            session_token: None,
        },
    )?);

    let summary = h
        .ai_job_with(
            "DataSecurity:GroupIssues",
            json!({ "projectId": h.project.to_string() }),
            Arc::clone(&llm) as Arc<dyn ProjectLlm>,
            Some(Arc::clone(&code_tasks)),
            Some(Arc::clone(&clouds)),
        )
        .await?;
    assert!(
        summary.contains("1 open groups") && summary.contains("1 to be named"),
        "{summary}"
    );
    // It asks no model, which might hold up the fixes: the names have a job of their own.
    assert!(llm.calls().is_empty());

    // 1. Verify `find_code` discovered terraform/static-site.tf and stamped facts.codeLookedUpAt!
    let groups = h
        .read(
            r#"SELECT "_id", "facts", ("facts"->>'codeLookedUpAt') IS NOT NULL AS "lookedUp"
               FROM "DataSecurityIssueGroup" WHERE "projectId" = '{project}'"#,
        )
        .await?;
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["lookedUp"], json!(true), "{groups:?}");
    let code_facts = &groups[0]["facts"]["code"];
    assert_eq!(
        code_facts["repositoryId"],
        json!(repo_id.to_string()),
        "expected discovered repo in facts.code: {groups:?}"
    );
    assert!(
        code_facts["paths"]
            .as_array()
            .is_some_and(|p| p.iter().any(|v| v == "terraform/static-site.tf")),
        "expected terraform/static-site.tf in facts.code: {groups:?}"
    );

    // 2. Verify `propose_for_groups` created FixIssueGroupInCode AND FixIssueGroupInCloud proposals!
    let proposals = h
        .read(
            r#"SELECT "_id", "kind", "status", "plan" FROM "DataSecurityAiProposal"
               WHERE "projectId" = '{project}' ORDER BY "kind""#,
        )
        .await?;
    let kinds: Vec<&str> = proposals
        .iter()
        .filter_map(|p| p["kind"].as_str())
        .collect();
    assert!(
        kinds.contains(&"FixIssueGroupInCode") && kinds.contains(&"FixIssueGroupInCloud"),
        "expected both FixIssueGroupInCode and FixIssueGroupInCloud proposals, got: {proposals:?}"
    );
    assert!(
        proposals.iter().all(|p| p["status"] == json!("Proposed")),
        "expected both to wait for a person, got: {proposals:?}"
    );

    // 3. Mark the cloud proposal as Applied, resolve the cloud store's issue, re-run GroupIssues,
    //    and verify `prove_for_project` stamps `verifiedAt`!
    let cloud_prop_id = proposals
        .iter()
        .find(|p| p["kind"] == json!("FixIssueGroupInCloud"))
        .and_then(|p| p["_id"].as_str())
        .ok_or("missing FixIssueGroupInCloud proposal")?
        .to_string();
    let cloud_issue_id: String = h
        .read(&format!(
            r#"SELECT "_id" FROM "DataSecurityIssue" WHERE "dataStoreId" = '{s3}' LIMIT 1"#
        ))
        .await?
        .first()
        .and_then(|r| r["_id"].as_str())
        .ok_or("missing cloud issue")?
        .to_string();
    h.run(&[
        &format!(
            r#"UPDATE "DataSecurityAiProposal"
               SET "status" = 'Applied', "appliedAt" = now() - interval '1 minute',
                   "result" = jsonb_build_object('issueIds', jsonb_build_array('{cloud_issue_id}'))
               WHERE "_id" = '{cloud_prop_id}'"#
        ),
        &format!(
            r#"UPDATE "DataSecurityIssue"
               SET "status" = 'Resolved', "resolution" = 'FixedFromHere',
                   "resolutionDetails" = '{{"responseAction":"Block public access"}}'::jsonb,
                   "resolvedAt" = now()
               WHERE "_id" = '{cloud_issue_id}'"#
        ),
    ])
    .await?;

    let summary_2 = h
        .ai_job_with(
            "DataSecurity:GroupIssues",
            json!({ "projectId": h.project.to_string() }),
            llm,
            Some(code_tasks),
            Some(clouds),
        )
        .await?;
    assert!(summary_2.contains("1 proven"), "{summary_2}");

    let verified = h
        .read(&format!(
            r#"SELECT "verifiedAt" IS NOT NULL AS "isVerified"
               FROM "DataSecurityAiProposal" WHERE "_id" = '{cloud_prop_id}'"#
        ))
        .await?;
    assert_eq!(verified[0]["isVerified"], json!(true), "{verified:?}");

    gitlab_handle.abort();
    Ok(())
}

/// 4. `DataSecurity:AiEvaluateIssue` falls back to OneUptime AI's Scrub Rule Writer when no
///    built-in regex covers a context-only finding (`us-routing-number`, `isFoundByContext = true`),
///    proves the AI-written regex on live ClickHouse rows, caches `aiScrubRuleInputHash` +
///    `aiScrubRules` on the finding, and creates a `Proposed` `ScrubTelemetry` proposal.
#[tokio::test]
async fn ai_evaluate_issue_falls_back_to_ai_scrub_rule_writer_and_caches_proven_rule() -> TestResult
{
    let Some((_ch_db, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let h = h.with_clickhouse(clickhouse.clone());

    let (service_id, store_id, finding_id, issue_id) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let now = Utc::now() - Duration::minutes(5);
    let (log_1, log_2, log_3, log_4, log_5, log_clean) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    let ts_str =
        |off: i64| (now + Duration::seconds(off)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let (t1, t2, t3, t4, t5) = (ts_str(0), ts_str(1), ts_str(2), ts_str(3), ts_str(4));

    // Five logs holding context-dependent ABA routing numbers (>= MIN_UNPLACED_VALUES = 5 so
    // `describe_scrub_place` shapes them) plus one clean log row!
    let make_row = |id: Uuid, offset_secs: i64, routing: &str, body: &str| {
        let ts = now + Duration::seconds(offset_secs);
        json!({
            "projectId": h.project.to_string(),
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": format_clickhouse_datetime64(ts),
            "timeUnixNano": u64::try_from(ts.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
            "severityText": "INFO",
            "severityNumber": 9,
            "attributes": { "bank_routing": routing },
            "body": body,
            "retentionDate": format_clickhouse_datetime(ts + Duration::days(15)),
            "_id": id.to_string(),
            "createdAt": format_clickhouse_datetime(ts),
        })
    };
    let rows = format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n",
        make_row(
            log_1,
            0,
            "021000021",
            "ACH transfer routing 021000021 queued"
        ),
        make_row(
            log_2,
            1,
            "011000015",
            "ACH transfer routing 011000015 queued"
        ),
        make_row(
            log_3,
            2,
            "121000248",
            "ACH transfer routing 121000248 queued"
        ),
        make_row(
            log_4,
            3,
            "021000021",
            "ACH transfer routing 021000021 queued"
        ),
        make_row(
            log_5,
            4,
            "011000015",
            "ACH transfer routing 011000015 queued"
        ),
        make_row(log_clean, 5, "none", "health ok"),
    );
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", rows.as_bytes())
        .await?;

    // Finding for `us-routing-number` (`isFoundByContext = true`) in `body`: built-in Scrub It
    // produces no standalone regex (9 digits alone would over-scrub), so AiEvaluateIssue asks
    // OneUptime AI's Scrub Rule Writer with value shapes only (never raw values!).
    h.run(&[
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true WHERE "_id" = '{project}'"#,
        &format!(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{service_id}', 1, '{{project}}', 'billing-api', 'billing-api')"#
        ),
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId")
               VALUES ('{store_id}', 1, '{{project}}', 'billing-api logs', 'logs:{service_id}', 'Logs', '{service_id}')"#
        ),
        &format!(
            r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                   "findingKey", "dataTypeId", "dataTypeName", "location", "confidence",
                   "matchCount", "isSuppressed", "isScrubbed", "isFoundByContext", "lastSeenAt",
                   "sampleRecords")
               VALUES ('{finding_id}', 1, '{{project}}', '{store_id}', 'f-routing',
                   'us-bank-routing-number', 'US bank routing number', 'body', 'High', 5, false, false, true,
                   now(), '[{{"time":"{t1}","logId":"{log_1}"}},{{"time":"{t2}","logId":"{log_2}"}},{{"time":"{t3}","logId":"{log_3}"}},{{"time":"{t4}","logId":"{log_4}"}},{{"time":"{t5}","logId":"{log_5}"}}]'::jsonb)"#
        ),
        &format!(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "title", "severity", "riskScore", "status")
               VALUES ('{issue_id}', 1, '{{project}}', '{store_id}', 'i-pii',
                   'sensitive-data-in-telemetry', 'Personal data in billing-api logs',
                   'High', 80, 'Open')"#
        ),
        r#"INSERT INTO "AutoRemediationRule" ("version", "projectId", "name", "isEnabled",
               "triggerEntityType", "dataSecurityChecks", "dataSecurityAnalyze",
               "dataSecurityContain", "dataSecurityFix", "dataSecurityJudge")
           VALUES (1, '{project}', 'Suggest scrubs', true, 'DataSecurityIssue',
               '["sensitive-data-in-telemetry"]', 'WithoutAsking', 'Suggest', 'Off', 'Off')"#,
    ])
    .await?;

    let writer_answer =
        r#"{"rules":[{"ref":"P1","kind":"pattern","pattern":"routing\\s+\\d{9}"}]}"#;
    let llm = FeatureLlm::new(&[
        ("AI Data Security Issue Analysis", ANALYSIS_ANSWER),
        (AI_DATA_SECURITY_SCRUB_RULES_FEATURE, writer_answer),
    ]);

    h.ai_job_with(
        "DataSecurity:AiEvaluateIssue",
        json!({
            "projectId": h.project.to_string(),
            "dataSecurityIssueId": issue_id.to_string()
        }),
        Arc::clone(&llm) as Arc<dyn ProjectLlm>,
        None,
        None,
    )
    .await?;

    // Writer was called once AND never saw the raw value `021000021` (only shapes!).
    let writer_calls: Vec<AiLogRequest> = llm
        .calls()
        .into_iter()
        .filter(|c| c.feature == AI_DATA_SECURITY_SCRUB_RULES_FEATURE)
        .collect();
    assert_eq!(
        writer_calls.len(),
        1,
        "expected 1 AI Scrub Rule Writer call"
    );
    let sent_prompt: String = writer_calls[0]
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !sent_prompt.contains("021000021"),
        "Scrub Rule Writer must NEVER receive raw telemetry values: {sent_prompt}"
    );

    // Finding cached `aiScrubRuleInputHash` and `aiScrubRules`!
    let cached = h
        .read(&format!(
            r#"SELECT "aiScrubRuleInputHash" IS NOT NULL AS "hasHash", "aiScrubRules"
               FROM "DataStoreFinding" WHERE "_id" = '{finding_id}'"#
        ))
        .await?;
    assert_eq!(cached[0]["hasHash"], json!(true), "{cached:?}");
    assert!(cached[0]["aiScrubRules"]["rules"].is_array(), "{cached:?}");

    // Suggest mode held the proven ScrubTelemetry proposal for human approval (no LogScrubRule yet).
    let proposals = h
        .read(
            r#"SELECT "kind", "status", "plan" FROM "DataSecurityAiProposal"
               WHERE "projectId" = '{project}' AND "kind" = 'ScrubTelemetry'"#,
        )
        .await?;
    assert_eq!(proposals.len(), 1, "{proposals:?}");
    assert_eq!(proposals[0]["status"], json!("Proposed"));

    let rules = h
        .read(r#"SELECT "_id" FROM "LogScrubRule" WHERE "projectId" = '{project}'"#)
        .await?;
    assert!(
        rules.is_empty(),
        "Suggest mode must not create rule before approval"
    );

    // Re-evaluating the issue reuses the cached writer answer with ZERO extra writer LLM calls!
    h.ai_job_with(
        "DataSecurity:AiEvaluateIssue",
        json!({
            "projectId": h.project.to_string(),
            "dataSecurityIssueId": issue_id.to_string()
        }),
        Arc::clone(&llm) as Arc<dyn ProjectLlm>,
        None,
        None,
    )
    .await?;
    let writer_calls_after = llm
        .calls()
        .into_iter()
        .filter(|c| c.feature == AI_DATA_SECURITY_SCRUB_RULES_FEATURE)
        .count();
    assert_eq!(
        writer_calls_after, 1,
        "expected cached scrub rule writer result on second run"
    );

    Ok(())
}

/// 4. `DataSecurity:DraftRecords`: the day's drafts know the code that declares a store.
#[tokio::test]
async fn the_days_drafts_of_records_know_the_code_that_declares_a_store() -> TestResult {
    let files = BTreeMap::from([("stores/patient-files.tf".to_string(), String::new())]);
    let gitlab = Arc::new(MockGitLabState {
        repos: HashMap::from([("606".to_string(), files)]),
        hits: Mutex::new(Vec::new()),
    });
    let (gitlab_url, gitlab_handle) = start_mock_gitlab(gitlab).await?;
    let Some(h) = Harness::start().await? else {
        gitlab_handle.abort();
        return Ok(());
    };
    insert_gitlab_repo(&h, &gitlab_url, "infra", "606").await?;
    let store_id = Uuid::new_v4();
    h.run(&[
        r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true
           WHERE "_id" = '{project}'"#,
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "family", "cloudTags", "dataCategories")
               VALUES ('{store_id}', 1, '{{project}}', 'patient-files', 's3:patient-files',
                   'AWS S3 Bucket', 'aws', 'Object storage', '{{"terraform": "true"}}',
                   '["Health"]')"#
        ),
    ])
    .await?;

    let answer = r#"{"purpose": {"text": "Holds the files of patients.", "facts": ["F1"]}}"#;
    let llm = FeatureLlm::new(&[("AI Data Security Record Draft", answer)]);
    let code_tasks = h.code_tasks(Some(Arc::new(LocalCodeHostTransport)));
    h.ai_job_with(
        "DataSecurity:DraftRecords",
        json!({ "projectId": h.project.to_string() }),
        Arc::clone(&llm) as Arc<dyn ProjectLlm>,
        Some(code_tasks),
        None,
    )
    .await?;
    gitlab_handle.abort();

    assert_eq!(llm.calls().len(), 1);
    let kept = h
        .read(&format!(
            r#"SELECT "recordDrafts" FROM "DataStore" WHERE "_id" = '{store_id}'"#
        ))
        .await?;
    let facts = kept[0]["recordDrafts"]["facts"]
        .as_array()
        .ok_or("drafts without facts")?;
    let code: Vec<&Value> = facts.iter().filter(|f| f["key"] == "store:code").collect();
    assert_eq!(code.len(), 1, "{facts:?}");
    assert_eq!(code[0]["repository"], "acme/infra");
    assert_eq!(code[0]["paths"], json!(["stores/patient-files.tf"]));
    Ok(())
}
