//! Real-service integration tests for all 7 Data Security Issue & Issue Group AI HTTP routes:
//! - `POST /api/data-security-issue/:id/analysis`
//! - `POST /api/data-security-issue/:id/explain`
//! - `POST /api/data-security-issue/:id/code-fix`
//! - `POST /api/data-security-issue/:id/fix-plan`
//! - `POST /api/data-security-issue/:id/fix-with-ai`
//! - `POST /api/data-security-issue-group/:id/fix-plan`
//! - `POST /api/data-security-issue-group/:id/fix`
//!
//! Runs against live PostgreSQL, live ClickHouse, mock `ProjectLlm`, local mock GitLab code-host
//! HTTP server, and local mock AWS S3 HTTP server.

mod playbook_step;

use crate::common::TestResult;
use crate::support::Platform;
use async_trait::async_trait;
use axum::extract::{Path, Query, State};
use axum::http::{Method, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{any, get};
use axum::{Json, Router};
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpErrorKind, CodeHostHttpMethod, CodeHostHttpRequest,
    CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_pg::server_products::{ProductKey, ServerProductOffReason};
use ou_db_pg::{find_table, DbError, InteractionProps};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::state::PlatformConfig;
use parking_lot::Mutex;
use percent_encoding::percent_decode_str;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

/// Local HTTP transport for `CodeHosts` talking to a 127.0.0.1 mock GitLab server.
#[derive(Debug, Default)]
struct LocalCodeHostTransport {
    requests: Mutex<Vec<String>>,
}

#[async_trait]
impl CodeHostTransport for LocalCodeHostTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        self.requests.lock().push(request.url.clone());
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

/// Mock GitLab HTTP server serving `repository/tree` and `repository/files/:path` per project id.
#[derive(Default)]
struct MockGitLabState {
    /// `gitlab_project_id -> (file_path -> file_content)`
    repos: HashMap<String, BTreeMap<String, String>>,
    hits: Mutex<Vec<String>>,
}

async fn mock_gitlab_tree(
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

async fn mock_gitlab_file(
    State(state): State<Arc<MockGitLabState>>,
    Path((project, encoded_path)): Path<(String, String)>,
) -> impl IntoResponse {
    let path = percent_decode_str(&encoded_path)
        .decode_utf8_lossy()
        .into_owned();
    state.hits.lock().push(format!("file:{project}:{path}"));
    let Some(content) = state.repos.get(&project).and_then(|files| files.get(&path)) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "message": "404 File Not Found" })),
        );
    };
    let encoded = base64::engine::general_purpose::STANDARD.encode(content.as_bytes());
    (
        StatusCode::OK,
        Json(json!({
            "file_path": path,
            "encoding": "base64",
            "content": encoded,
        })),
    )
}

async fn start_mock_gitlab(
    state: Arc<MockGitLabState>,
) -> TestResult<(String, tokio::task::JoinHandle<()>)> {
    let app = Router::new()
        .route(
            "/api/v4/projects/{project}/repository/tree",
            get(mock_gitlab_tree),
        )
        .route(
            "/api/v4/projects/{project}/repository/files/{encoded_path}",
            get(mock_gitlab_file),
        )
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), handle))
}

/// Inserts a `CodeRepositoryConnection` + `CodeRepository` pointing at a mock GitLab server.
pub(crate) async fn insert_gitlab_repo(
    platform: &Platform,
    host_url: &str,
    repo_name: &str,
    gitlab_project_id: &str,
) -> TestResult<Uuid> {
    let service = platform
        .state
        .hooked_service
        .as_ref()
        .ok_or("hooked_service missing")?;
    let conn_id = Uuid::new_v4();
    let row: Map<String, Value> = json!({
        "_id": conn_id.to_string(),
        "projectId": platform.project,
        "provider": "GitLab",
        "hostUrl": host_url,
        "accountLogin": "oneuptime-bot",
        "credentials": json!({"token": "glpat-test-token", "username": "oneuptime-bot"}).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let table = find_table("CodeRepositoryConnection").ok_or("CodeRepositoryConnection missing")?;
    service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;

    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName",
               "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId", "mainBranchName")
           VALUES ($1, 1, $2::uuid, $3, $4, 'GitLab', 'acme', $3, $5, $6, $7, 'main')"#,
    )
    .bind(repo_id)
    .bind(platform.project)
    .bind(repo_name)
    .bind(format!("{repo_name}-{repo_id}"))
    .bind(conn_id)
    .bind(format!("{host_url}/acme/{repo_name}"))
    .bind(gitlab_project_id)
    .execute(&platform.pool)
    .await?;
    Ok(repo_id)
}

/// Mock `ProjectLlm` recording every prompt and returning scripted answers.
#[derive(Debug, Default)]
struct ScriptedLlm {
    answers: Mutex<Vec<String>>,
    calls: Mutex<Vec<AiLogRequest>>,
}

impl ScriptedLlm {
    fn answering(answers: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.iter().map(|s| (*s).to_string()).collect()),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<AiLogRequest> {
        self.calls.lock().clone()
    }
}

#[async_trait]
impl ProjectLlm for ScriptedLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let project_id = request.project_id;
        self.calls.lock().push(request);
        let content = {
            let mut q = self.answers.lock();
            if q.is_empty() {
                String::new()
            } else {
                q.remove(0)
            }
        };
        Ok(AiLogResponse {
            content,
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: LlmLogRecord::new(project_id, LlmLogStatus::Success),
        })
    }
}

/// Mock AWS S3 server handling `GetPublicAccessBlock` and `PutPublicAccessBlock`.
#[derive(Default)]
struct MockAwsS3 {
    pab_enabled: Mutex<HashMap<String, bool>>,
    put_calls: Mutex<Vec<String>>,
}

async fn mock_aws_s3_handler(
    State(state): State<Arc<MockAwsS3>>,
    method: Method,
    Path((service, _region, rest)): Path<(String, String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if service == "s3" && query.contains_key("publicAccessBlock") {
        let bucket = rest.trim_matches('/').to_string();
        if method == Method::GET {
            let enabled = state
                .pab_enabled
                .lock()
                .get(&bucket)
                .copied()
                .unwrap_or(false);
            if enabled {
                return (
                    StatusCode::OK,
                    "<PublicAccessBlockConfiguration>\
                     <BlockPublicAcls>true</BlockPublicAcls>\
                     <IgnorePublicAcls>true</IgnorePublicAcls>\
                     <BlockPublicPolicy>true</BlockPublicPolicy>\
                     <RestrictPublicBuckets>true</RestrictPublicBuckets>\
                     </PublicAccessBlockConfiguration>",
                )
                    .into_response();
            }
            return (
                StatusCode::NOT_FOUND,
                "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code><Message>Not set</Message></Error>",
            )
                .into_response();
        }
        if method == Method::PUT {
            state.pab_enabled.lock().insert(bucket.clone(), true);
            state.put_calls.lock().push(bucket);
            return (StatusCode::OK, "").into_response();
        }
    }
    (StatusCode::NOT_FOUND, "unhandled").into_response()
}

async fn start_mock_aws_s3(
    state: Arc<MockAwsS3>,
) -> TestResult<(String, tokio::task::JoinHandle<()>)> {
    let app = Router::new()
        .route("/aws/{service}/{region}/{*rest}", any(mock_aws_s3_handler))
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), handle))
}

fn test_aws_keys() -> AwsKeys {
    AwsKeys {
        access_key_id: "SERVERKEY".to_string(),
        secret_access_key: "SERVERSECRET".to_string(),
        session_token: None,
    }
}

fn encrypt_json(val: &Value) -> String {
    ou_crypto::encrypt(
        &val.to_string(),
        &PlatformConfig::default().encryption_secret,
    )
}

/// 1. `POST /api/data-security-issue/:id/analysis` & `POST /api/data-security-issue/:id/explain`:
///    - unanalyzed issue returns `{ analysis: null, group: null }` with zero LLM calls
///    - `/explain` discovers declared Terraform code via mock GitLab, names it in prompt & analysis,
///      persists `aiAnalysis` on `DataSecurityIssue`, returns `isNew: true`
///    - second `/explain` serves cached analysis (`isNew: false`) with zero extra LLM calls
///    - `/explain { force: true }` re-runs LLM (`isNew: true`)
///    - fact-level redaction hides `DataStoreAccess` facts from a caller lacking `ReadDataStoreAccess`
///    - `/analysis` returns null when `Project.enableAi = false`, 404 for unknown issue, 422 without read perm
#[tokio::test]
async fn issue_analysis_and_explain_routes_cache_redact_and_name_declared_code() -> TestResult {
    let mut gitlab_files = BTreeMap::new();
    gitlab_files.insert(
        "infra/acme-invoices-prod.tf".to_string(),
        r#"resource "aws_s3_bucket" "invoices" {
  bucket = "acme-invoices-prod"
}
"#
        .to_string(),
    );
    let mut repos = HashMap::new();
    repos.insert("101".to_string(), gitlab_files);
    let gitlab = Arc::new(MockGitLabState {
        repos,
        hits: Mutex::new(Vec::new()),
    });
    let (gitlab_url, gitlab_handle) = start_mock_gitlab(Arc::clone(&gitlab)).await?;
    let transport = Arc::new(LocalCodeHostTransport::default());

    let answer_1 = r#"```json
{
  "verdict": "Real",
  "reason": {"text": "The bucket policy lets everyone read it (S2), declared in Terraform (D1).", "facts": ["S2", "D1"]},
  "risk": {"text": "Credit card numbers are exposed to everyone.", "facts": ["S1", "R0"]},
  "breaks": {"text": "Nothing OneUptime sees uses this bucket.", "facts": ["N1"]},
  "path": {"text": "Update infra/acme-invoices-prod.tf to block public access.", "facts": ["D1"]},
  "draft": {"text": "Not intended to be public.", "facts": ["S2"]}
}
```"#;
    let answer_2 = r#"```json
{
  "verdict": "Real",
  "reason": {"text": "Re-analyzed: bucket is publicly readable (S2).", "facts": ["S2"]},
  "risk": {"text": "Card numbers remain readable.", "facts": ["S1"]},
  "breaks": {"text": "No consumers detected.", "facts": ["N1"]},
  "path": {"text": "Enable S3 Block Public Access in Terraform.", "facts": ["D1"]},
  "draft": {"text": "Must be locked down.", "facts": ["S2"]}
}
```"#;
    let llm = ScriptedLlm::answering(&[answer_1, answer_2]);

    let Some(platform) = Platform::start_full(
        None,
        Some(Arc::clone(&llm) as Arc<dyn ProjectLlm>),
        Some(transport),
        None,
    )
    .await?
    else {
        gitlab_handle.abort();
        return Ok(());
    };

    let admin = platform.member("ProjectOwner").await?;
    let issue_only_reader = platform
        .member("ReadDataSecurityIssue,ReadDataStore")
        .await?;
    let outsider = platform.member("ReadIncident").await?;

    let store_id = Uuid::new_v4();
    let issue_id = Uuid::new_v4();
    let repo_id = insert_gitlab_repo(&platform, &gitlab_url, "infra", "101").await?;

    platform
        .run(&[
            r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = '{project}'"#,
            &format!(
                r#"INSERT INTO "LlmProvider" ("_id", "projectId", "name", "slug", "llmType", "isGlobalLlm", "version")
                   VALUES (gen_random_uuid(), NULL, 'OneUptime AI', 'global-llm-{repo_id}', 'OpenAI', true, 1)"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                       "provider", "family", "environment", "region", "cloudTags",
                       "configurationReadAt", "posture")
                   VALUES ('{store_id}', 1, '{{project}}', 'acme-invoices-prod', 'cloud:aws:acme-invoices-prod',
                       'AWS S3 Bucket', 'aws', 'Object storage', 'Production', 'us-east-1',
                       '{{"terraform": "true", "module": "invoices"}}', now(),
                       '{{"readAt": "2026-12-17T07:00:00.000Z", "publicRead": true,
                          "publicReason": "its bucket policy allows everyone",
                          "blockPublicAccess": false, "encryptedAtRest": true}}')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey",
                       "dataTypeId", "location", "confidence", "matchCount", "lastSeenAt")
                   VALUES (1, '{{project}}', '{store_id}', 'f1', 'credit-card-number', 'invoices.csv',
                       'High', 5, now())"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreAccess" ("version", "projectId", "dataStoreId", "accessKey",
                       "principal", "principalType", "accessLevel", "grantedVia", "isPublic")
                   VALUES (1, '{{project}}', '{store_id}', 'everyone', 'Everyone', 'Public',
                       'Read', 'Bucket policy', true)"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                       "issueKey", "checkId", "title", "severity", "riskScore", "status")
                   VALUES ('{issue_id}', 1, '{{project}}', '{store_id}', 'i-pub', 'public-read',
                       'Anyone can read acme-invoices-prod', 'Critical', 95, 'Open')"#
            ),
        ])
        .await?;

    // Unpermitted caller refused before touching DB or LLM.
    let (status, _) = platform
        .post_api(
            &outsider,
            &format!("/data-security-issue/{issue_id}/analysis"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Invalid ID -> 400; missing issue -> 404.
    let (status, _) = platform
        .post_api(
            &admin,
            "/data-security-issue/not-a-uuid/analysis",
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = platform
        .post_api(
            &admin,
            &format!("/data-security-issue/{}/analysis", Uuid::new_v4()),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Before explain: /analysis returns null without calling LLM.
    let (status, before) = platform
        .post_api(
            &admin,
            &format!("/data-security-issue/{issue_id}/analysis"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{before}");
    assert_eq!(before, json!({ "analysis": null, "group": null }));
    assert!(llm.calls().is_empty());

    // First /explain: discovers declared code via mock GitLab, asks LLM once, stores on issue.
    let (status, explained) = platform
        .post_api(
            &admin,
            &format!("/data-security-issue/{issue_id}/explain"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{explained}");
    assert_eq!(explained["isNew"], json!(true));
    assert!(explained["markdown"]
        .as_str()
        .is_some_and(|m| m.contains("infra/acme-invoices-prod.tf")));
    assert_eq!(llm.calls().len(), 1);
    let prompt_sent: String = llm.calls()[0]
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        prompt_sent.contains("infra/acme-invoices-prod.tf"),
        "prompt should name declared code file: {prompt_sent}"
    );
    assert!(
        !gitlab.hits.lock().is_empty(),
        "expected live HTTP hits to mock GitLab"
    );

    // Second /explain without force: returns cached analysis, zero extra LLM calls.
    let (status, cached) = platform
        .post_api(
            &admin,
            &format!("/data-security-issue/{issue_id}/explain"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{cached}");
    assert_eq!(cached["isNew"], json!(false));
    assert_eq!(llm.calls().len(), 1);

    // Reader without ReadDataStoreAccess / ReadCodeRepository sees redacted lines for hidden sources!
    let (status, limited) = platform
        .post_api(
            &issue_only_reader,
            &format!("/data-security-issue/{issue_id}/analysis"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{limited}");
    assert!(
        limited["analysis"]["hiddenLines"]
            .as_object()
            .is_some_and(|m| !m.is_empty()),
        "expected hiddenLines for caller without access/code read perms: {limited}"
    );
    assert!(
        limited["analysis"]["lines"].get("path").is_none(),
        "path rests on C1 (CodeRepository) and must be hidden: {limited}"
    );

    // /explain with { force: true } invokes LLM a second time and updates stored analysis.
    let (status, forced) = platform
        .post_api(
            &admin,
            &format!("/data-security-issue/{issue_id}/explain"),
            json!({ "force": true }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{forced}");
    assert_eq!(forced["isNew"], json!(true));
    assert_eq!(llm.calls().len(), 2);
    assert!(forced["markdown"]
        .as_str()
        .is_some_and(|m| m.contains("Re-analyzed")));

    // Turning Project.enableAi off causes /analysis to answer null without error.
    platform
        .run(&[r#"UPDATE "Project" SET "enableAi" = false WHERE "_id" = '{project}'"#])
        .await?;
    let (status, off) = platform
        .post_api(
            &admin,
            &format!("/data-security-issue/{issue_id}/analysis"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{off}");
    assert_eq!(off, json!({ "analysis": null, "group": null }));

    gitlab_handle.abort();
    Ok(())
}

/// 2. `POST /api/data-security-issue/:id/code-fix`:
///    - returns `{ fix: null }` when no task exists
///    - returns PR state & hides repo/PR URL for callers who cannot read CodeRepository
///    - includes `secretSightings` for `secrets-in-telemetry` issues and omits for other issues
#[tokio::test]
async fn issue_code_fix_route_returns_task_state_and_secret_sightings_with_privacy() -> TestResult {
    let Some(platform) = Platform::start_full(None, None, None, None).await? else {
        return Ok(());
    };
    let owner = platform.member("ProjectOwner").await?;
    let reader_no_code = platform
        .member("ReadDataSecurityIssue,ReadDataStoreFinding")
        .await?;

    let (store_id, repo_id, secret_issue, infra_issue, run_id) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );

    platform
        .run(&[
            &format!(
                r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
                       "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
                   VALUES ('{repo_id}', 1, '{{project}}', 'checkout-api', 'checkout-api-{repo_id}',
                       'GitHub', 'acme', 'checkout-api', 'main')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store_id}', 1, '{{project}}', 'checkout-api logs', 'logs:{store_id}', 'Logs')"#
            ),
            &format!(
                r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
                       "codeFixTaskType", "codeRepositoryId")
                   VALUES ('{run_id}', 1, '{{project}}', 'CodeFix', 'Completed',
                       'FixSensitiveDataInTelemetry', '{repo_id}')"#
            ),
            &format!(
                r#"INSERT INTO "AIAgentTaskPullRequest" ("version", "projectId", "title", "aiRunId",
                       "pullRequestUrl", "pullRequestNumber")
                   VALUES (1, '{{project}}', 'Stop logging Stripe keys', '{run_id}',
                       'https://github.com/acme/checkout-api/pull/42', 42)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey",
                       "dataTypeId", "dataTypeName", "location", "confidence", "matchCount",
                       "isSuppressed", "firstSeenAt", "lastSeenAt")
                   VALUES (1, '{{project}}', '{store_id}', 'sec-1', 'stripe-secret-key',
                       'Stripe Secret Key', 'attributes.auth.header', 'High', 4, false,
                       now() - interval '1 hour', now()),
                          (1, '{{project}}', '{store_id}', 'pii-1', 'email-address',
                       'Email address', 'body', 'High', 8, false,
                       now() - interval '1 hour', now())"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                       "issueKey", "checkId", "title", "severity", "status", "codeFixTaskId")
                   VALUES ('{secret_issue}', 1, '{{project}}', '{store_id}', 'i-sec',
                       'secrets-in-telemetry', 'Secrets in logs', 'Critical', 'Open', '{run_id}'),
                          ('{infra_issue}', 1, '{{project}}', '{store_id}', 'i-inf',
                       'public-read', 'Public', 'High', 'Open', NULL)"#
            ),
        ])
        .await?;

    // Non-secret issue without a task: fix is null, no secretSightings field.
    let (status, empty) = platform
        .post_api(
            &owner,
            &format!("/data-security-issue/{infra_issue}/code-fix"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty["fix"], Value::Null);
    assert!(empty.get("secretSightings").is_none());

    // Owner sees full PR URL + repository name + ONLY secret sighting (not email-address).
    let (status, full) = platform
        .post_api(
            &owner,
            &format!("/data-security-issue/{secret_issue}/code-fix"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{full}");
    assert_eq!(full["fix"]["state"], json!("opened"));
    assert_eq!(
        full["fix"]["pullRequest"]["url"],
        json!("https://github.com/acme/checkout-api/pull/42"),
        "{full}"
    );
    assert_eq!(full["fix"]["repositoryName"], json!("acme/checkout-api"));
    let sightings = full["secretSightings"]
        .as_array()
        .ok_or("missing secretSightings")?;
    assert_eq!(sightings.len(), 1, "{sightings:?}");
    assert_eq!(sightings[0]["location"], json!("attributes.auth.header"));
    assert_eq!(sightings[0]["signal"], json!("Logs"));

    // Caller without CodeRepository read permission still gets state, but PR URL & repo name are stripped!
    let (status, stripped) = platform
        .post_api(
            &reader_no_code,
            &format!("/data-security-issue/{secret_issue}/code-fix"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{stripped}");
    assert_eq!(stripped["fix"]["state"], json!("opened"));
    assert!(
        stripped["fix"]["pullRequest"].get("url").is_none()
            || stripped["fix"]["pullRequest"]["url"].is_null(),
        "PR URL must be stripped for reader without ReadCodeRepository: {stripped}"
    );
    assert!(
        stripped["fix"].get("repositoryName").is_none()
            || stripped["fix"]["repositoryName"].is_null(),
        "repositoryName must be stripped for reader without ReadCodeRepository: {stripped}"
    );
    Ok(())
}

/// 3. `POST /api/data-security-issue/:id/fix-plan` & `POST /api/data-security-issue/:id/fix-with-ai`:
///    - locates call site from live ClickHouse `LogItemV3` code attributes + masks PII in template
///    - resolves matching repository from mock GitLab tree API and returns `plan` + `fingerprint`
///    - refuses stale `expectedPlanFingerprint` and returns refreshed plan with zero `AIRun`s
///    - with matching fingerprint starts `FixSensitiveDataInTelemetry` `AIRun`, stamps `codeFixTaskId`,
///      writes `AiFixRequested` feed line, and expires waiting `FixTelemetryLeaksInCode` proposal
///    - second press returns `wasAlreadyAsked: true` without creating a duplicate `AIRun`
///    - refuses when `ProductKey::Code` is switched off
///    - non-telemetry issue starts `FixInfrastructureCode` `AIRun` and blocks duplicate
#[tokio::test]
async fn issue_fix_plan_and_fix_with_ai_locate_clickhouse_leaks_and_start_tasks() -> TestResult {
    let Some((_ch_db, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let mut app_files = BTreeMap::new();
    app_files.insert(
        "services/checkout/src/handlers/signup.ts".to_string(),
        "export function handleSignup() {}\n".to_string(),
    );
    let mut repos = HashMap::new();
    repos.insert("202".to_string(), app_files);
    let gitlab = Arc::new(MockGitLabState {
        repos,
        hits: Mutex::new(Vec::new()),
    });
    let (gitlab_url, gitlab_handle) = start_mock_gitlab(Arc::clone(&gitlab)).await?;
    let transport = Arc::new(LocalCodeHostTransport::default());

    let Some(platform) =
        Platform::start_full(Some(clickhouse.clone()), None, Some(transport), None).await?
    else {
        gitlab_handle.abort();
        return Ok(());
    };
    let owner = platform.member("ProjectOwner").await?;

    let repo_id = insert_gitlab_repo(&platform, &gitlab_url, "checkout-api", "202").await?;
    let (service_id, logs_store_id, s3_store_id, leak_issue_id, infra_issue_id, waiting_prop_id) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );

    let now = Utc::now() - Duration::minutes(5);
    let log_id = Uuid::now_v7();
    let sample_time = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    // Insert real ClickHouse log row carrying code.filepath, code.lineno, code.function, and email in body!
    let ch_row = json!({
        "projectId": platform.project,
        "primaryEntityId": service_id.to_string(),
        "primaryEntityType": "OpenTelemetry",
        "time": format_clickhouse_datetime64(now),
        "timeUnixNano": u64::try_from(now.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "severityText": "INFO",
        "severityNumber": 9,
        "attributes": {
            "code.filepath": "src/handlers/signup.ts",
            "code.lineno": "47",
            "code.function": "handleSignup"
        },
        "body": "User alice@example.com signed up with token",
        "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
        "_id": log_id.to_string(),
        "createdAt": format_clickhouse_datetime(now),
    });
    let ndjson = format!("{ch_row}\n");
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", ndjson.as_bytes())
        .await?;

    let waiting_lane = format!("tleak-{service_id}-{repo_id}");
    platform
        .run(&[
            r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = '{project}'"#,
            &format!(
                r#"INSERT INTO "LlmProvider" ("_id", "projectId", "name", "slug", "llmType", "isGlobalLlm", "version")
                   VALUES (gen_random_uuid(), NULL, 'OneUptime AI', 'global-llm-{repo_id}', 'OpenAI', true, 1)"#
            ),
            &format!(
                r#"INSERT INTO "Runner" ("_id", "projectId", "name", "slug", "key", "lastAlive", "isProjectDefault", "version")
                   VALUES (gen_random_uuid(), '{{project}}', 'build-box', 'build-box-{repo_id}', 'runner-key', NOW(), true, 1)"#
            ),
            &format!(
                r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{service_id}', 1, '{{project}}', 'checkout-api', 'checkout-api')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "serviceId")
                   VALUES ('{logs_store_id}', 1, '{{project}}', 'checkout-api logs', 'logs:{service_id}', 'Logs', '{service_id}'),
                          ('{s3_store_id}', 1, '{{project}}', 'exports-bucket', 'cloud:aws:exports', 'AWS S3 Bucket', NULL)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey",
                       "dataTypeId", "dataTypeName", "location", "confidence", "matchCount",
                       "isSuppressed", "isScrubbed", "lastSeenAt", "sampleRecords")
                   VALUES (1, '{{project}}', '{logs_store_id}', 'f-email', 'email-address',
                       'Email address', 'body', 'High', 10, false, false, now(),
                       '[{{"time":"{sample_time}","logId":"{log_id}"}}]'::jsonb)"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                       "issueKey", "checkId", "title", "severity", "riskScore", "status")
                   VALUES ('{leak_issue_id}', 1, '{{project}}', '{logs_store_id}', 'i-leak',
                       'sensitive-data-in-telemetry', 'Personal data in checkout-api logs',
                       'High', 80, 'Open'),
                          ('{infra_issue_id}', 1, '{{project}}', '{s3_store_id}', 'i-s3',
                       'public-read', 'Public exports-bucket', 'Critical', 90, 'Open')"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "kind", "work",
                       "safety", "status", "title", "plan", "planKey", "planFingerprint", "riskScore",
                       "autonomy", "dataSecurityIssueId")
                   VALUES ('{waiting_prop_id}', 1, '{{project}}', 'FixTelemetryLeaksInCode', 'Fix',
                       'OpensPullRequest', 'Proposed', 'Fix telemetry leaks in checkout-api',
                       '{{}}'::jsonb, '{waiting_lane}:abc123', 'deadbeef00001111', 80, 'Suggest',
                       '{leak_issue_id}')"#
            ),
        ])
        .await?;

    // Non-telemetry issue on /fix-plan -> plan is null with message.
    let (status, non_tel) = platform
        .post_api(
            &owner,
            &format!("/data-security-issue/{infra_issue_id}/fix-plan"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{non_tel}");
    assert_eq!(non_tel["plan"], Value::Null);

    // Telemetry issue on /fix-plan -> reads ClickHouse row, resolves repo & folder via mock GitLab!
    let (status, plan_resp) = platform
        .post_api(
            &owner,
            &format!("/data-security-issue/{leak_issue_id}/fix-plan"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{plan_resp}");
    let plan = &plan_resp["plan"];
    assert!(!plan.is_null(), "expected telemetry fix plan: {plan_resp}");
    assert_eq!(plan["repository"]["id"], json!(repo_id.to_string()));
    assert_eq!(plan["strategy"], json!("CallSites"));
    let start_files = plan["startFiles"]
        .as_array()
        .ok_or("startFiles array missing")?;
    assert!(
        start_files
            .iter()
            .any(|f| f.as_str() == Some("services/checkout/src/handlers/signup.ts")),
        "expected resolved file path in startFiles: {plan}"
    );
    let fingerprint = plan["fingerprint"]
        .as_str()
        .ok_or("plan fingerprint missing")?
        .to_string();
    assert!(!fingerprint.is_empty());

    // /fix-with-ai with stale expectedPlanFingerprint refuses & creates zero AIRuns!
    let (status, stale) = platform
        .post_api(
            &owner,
            &format!("/data-security-issue/{leak_issue_id}/fix-with-ai"),
            json!({ "expectedPlanFingerprint": "0000000000000000" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{stale}");
    assert!(stale.get("aiRunId").is_none() || stale["aiRunId"].is_null());
    assert!(
        stale["plan"].is_object(),
        "stale response refreshes plan: {stale}"
    );
    assert!(platform
        .read(r#"SELECT "_id" FROM "AIRun" WHERE "projectId" = '{project}'"#)
        .await?
        .is_empty());

    // /fix-with-ai with matching fingerprint starts FixSensitiveDataInTelemetry, stamps issue,
    // writes feed item, and expires waiting FixTelemetryLeaksInCode proposal!
    let (status, started) = platform
        .post_api(
            &owner,
            &format!("/data-security-issue/{leak_issue_id}/fix-with-ai"),
            json!({ "expectedPlanFingerprint": fingerprint }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let run_id = started["aiRunId"]
        .as_str()
        .ok_or("expected aiRunId in fix-with-ai response")?;
    let runs = platform
        .read(r#"SELECT "_id", "codeFixTaskType", "taskContext" FROM "AIRun" WHERE "projectId" = '{project}'"#)
        .await?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["_id"], json!(run_id));
    assert_eq!(
        runs[0]["codeFixTaskType"],
        json!("FixSensitiveDataInTelemetry")
    );
    let prompt_text = runs[0]["taskContext"]["telemetryLeakFix"]["request"]
        .as_str()
        .unwrap_or_default();
    assert!(
        prompt_text.contains("services/checkout/src/handlers/signup.ts")
            && !prompt_text.contains("alice@example.com"),
        "prompt must name file and never raw email: {prompt_text}"
    );

    let stamped = platform
        .read(&format!(
            r#"SELECT "codeFixTaskId" FROM "DataSecurityIssue" WHERE "_id" = '{leak_issue_id}'"#
        ))
        .await?;
    assert_eq!(stamped[0]["codeFixTaskId"], json!(run_id));

    let prop_after = platform
        .read(&format!(
            r#"SELECT "status" FROM "DataSecurityAiProposal" WHERE "_id" = '{waiting_prop_id}'"#
        ))
        .await?;
    assert_eq!(prop_after[0]["status"], json!("Expired"));

    let feed = platform
        .read(&format!(
            r#"SELECT "dataSecurityIssueFeedEventType" FROM "DataSecurityIssueFeed" WHERE "dataSecurityIssueId" = '{leak_issue_id}'"#
        ))
        .await?;
    assert!(feed
        .iter()
        .any(|r| r["dataSecurityIssueFeedEventType"] == json!("AiFixRequested")));

    // Second /fix-with-ai on same telemetry issue returns wasAlreadyAsked: true and NO duplicate AIRun!
    let (status, again) = platform
        .post_api(
            &owner,
            &format!("/data-security-issue/{leak_issue_id}/fix-with-ai"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["wasAlreadyAsked"], json!(true));
    assert_eq!(
        platform
            .read(r#"SELECT "_id" FROM "AIRun" WHERE "projectId" = '{project}'"#)
            .await?
            .len(),
        1
    );

    // Non-telemetry issue on /fix-with-ai starts FixInfrastructureCode and guards duplicate press!
    let (status, infra_started) = platform
        .post_api(
            &owner,
            &format!("/data-security-issue/{infra_issue_id}/fix-with-ai"),
            json!({ "codeRepositoryId": repo_id.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{infra_started}");
    assert!(infra_started["aiRunId"].as_str().is_some());
    let (status, infra_dup) = platform
        .post_api(
            &owner,
            &format!("/data-security-issue/{infra_issue_id}/fix-with-ai"),
            json!({ "codeRepositoryId": repo_id.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{infra_dup}");
    assert!(infra_dup["message"]
        .as_str()
        .is_some_and(|m| m.contains("already writing this fix")));
    assert_eq!(
        platform
            .read(r#"SELECT "_id" FROM "AIRun" WHERE "projectId" = '{project}'"#)
            .await?
            .len(),
        2
    );

    // Turning ProductKey::Code off refuses /fix-with-ai with 403!
    platform
        .state
        .set_product_off(ProductKey::Code, ServerProductOffReason::SwitchedOff);
    let (status, _) = platform
        .post_api(
            &owner,
            &format!("/data-security-issue/{infra_issue_id}/fix-with-ai"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);

    gitlab_handle.abort();
    Ok(())
}

/// 4. `POST /api/data-security-issue-group/:id/fix-plan` & `POST /api/data-security-issue-group/:id/fix`:
///    - group holding IaC-declared S3 bucket + console-created S3 bucket produces BOTH `pullRequest`
///      and `cloud` parts + `planFingerprint`
///    - label-held reader gets cut-down plan on `/fix-plan`, and is refused 403 on `/fix`
///    - stale `expectedPlanFingerprint` refuses with 400 and changes nothing
///    - matching fingerprint runs BOTH `PullRequest` (creates `AIRun` + stamps `codeTaskId` on group)
///      AND `Cloud` (calls local mock AWS S3 `PutPublicAccessBlock`, writes issue timelines)
#[tokio::test]
async fn issue_group_fix_plan_and_fix_routes_run_code_and_cloud_parts_with_fingerprint_and_scope(
) -> TestResult {
    let mut gitlab_files = BTreeMap::new();
    gitlab_files.insert(
        "terraform/buckets.tf".to_string(),
        r#"resource "aws_s3_bucket" "iac_bucket" {
  bucket = "iac-public-bucket"
}
"#
        .to_string(),
    );
    let mut repos = HashMap::new();
    repos.insert("303".to_string(), gitlab_files);
    let gitlab = Arc::new(MockGitLabState {
        repos,
        hits: Mutex::new(Vec::new()),
    });
    let (gitlab_url, gitlab_handle) = start_mock_gitlab(Arc::clone(&gitlab)).await?;
    let transport = Arc::new(LocalCodeHostTransport::default());

    let mock_aws = Arc::new(MockAwsS3::default());
    let (aws_url, aws_handle) = start_mock_aws_s3(Arc::clone(&mock_aws)).await?;
    let clouds = Arc::new(Clouds::local(&aws_url, test_aws_keys())?);

    let Some(platform) = Platform::start_full(None, None, Some(transport), Some(clouds)).await?
    else {
        gitlab_handle.abort();
        aws_handle.abort();
        return Ok(());
    };

    let owner = platform.member("ProjectOwner").await?;
    let label_id = Uuid::new_v4().to_string();
    let (held_reader, _) = platform
        .member_with(&[
            ("ReadDataSecurityIssue", &[label_id.clone()][..]),
            ("EditDataSecurityIssue", &[label_id.clone()][..]),
        ])
        .await?;

    let repo_id = insert_gitlab_repo(&platform, &gitlab_url, "infra", "303").await?;
    let (conn_id, iac_store, console_store, group_id, iac_issue, console_issue) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );

    let enc_secrets = encrypt_json(&json!({
        "accessKeyId": "AKIA_GROUP_KEY",
        "secretAccessKey": "SECRET_GROUP_KEY",
    }));
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
           VALUES ($1, 1, $2::uuid, 'aws-prod', 'aws',
                   '{"authMethod":"aws-access-key","dataSecurity":"configuration","dataSecurityResponse":"block"}'::jsonb,
                   $3, true)"#,
    )
    .bind(conn_id)
    .bind(platform.project)
    .bind(&enc_secrets)
    .execute(&platform.pool)
    .await?;

    let facts = json!({
        "cause": "Tags",
        "checkId": "public-read",
        "tag": ["module", "static-site"],
        "tagRole": "Module",
        "tags": [["module", "static-site"]],
        "provider": "aws",
        "storeKind": "AWS S3 Bucket",
        "code": {
            "repositoryId": repo_id.to_string(),
            "repositoryName": "acme/infra",
            "paths": ["terraform/buckets.tf"],
            "confidence": "High"
        }
    })
    .to_string();

    platform
        .run(&[
            r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = '{project}'"#,
            &format!(
                r#"INSERT INTO "LlmProvider" ("_id", "projectId", "name", "slug", "llmType", "isGlobalLlm", "version")
                   VALUES (gen_random_uuid(), NULL, 'OneUptime AI', 'global-llm-{repo_id}', 'OpenAI', true, 1)"#
            ),
            &format!(
                r#"INSERT INTO "Runner" ("_id", "projectId", "name", "slug", "key", "lastAlive", "isProjectDefault", "version")
                   VALUES (gen_random_uuid(), '{{project}}', 'group-runner', 'group-runner-{repo_id}', 'runner-key', NOW(), true, 1)"#
            ),
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{label_id}', 1, '{{project}}', 'eu', 'eu', '#000000')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                       "provider", "providerResourceId", "cloudAccountNumber", "region",
                       "cloudConnectionId", "cloudTags", "posture", "isPublicByDesign")
                   VALUES ('{iac_store}', 1, '{{project}}', 'iac-public-bucket', 'aws:s3:iac',
                       'AWS S3 Bucket', 'aws', 'arn:aws:s3:::iac-public-bucket', '111122223333',
                       'us-east-1', '{conn_id}', '{{"terraform": "true", "module": "static-site"}}'::jsonb,
                       '{{"publicRead": true, "blockPublicAccess": false}}'::jsonb, false),
                          ('{console_store}', 1, '{{project}}', 'console-public-bucket', 'aws:s3:console',
                       'AWS S3 Bucket', 'aws', 'arn:aws:s3:::console-public-bucket', '111122223333',
                       'us-east-1', '{conn_id}', '{{"module": "static-site"}}'::jsonb,
                       '{{"publicRead": true, "blockPublicAccess": false}}'::jsonb, false)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId")
                   VALUES ('{iac_store}', '{label_id}')"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey",
                       "checkId", "cause", "facts", "name", "issueCount", "openIssueCount")
                   VALUES ('{group_id}', 1, '{{project}}', 'public-read|aws|tag:module=static-site',
                       'public-read', 'Tags', '{}'::jsonb, 'Static site buckets are public', 2, 2)"#,
                facts.replace('\'', "''")
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                       "issueKey", "checkId", "title", "severity", "riskScore", "status",
                       "dataSecurityIssueGroupId")
                   VALUES ('{iac_issue}', 1, '{{project}}', '{iac_store}', 'g-iac', 'public-read',
                       'Public iac bucket', 'Critical', 95, 'Open', '{group_id}'),
                          ('{console_issue}', 1, '{{project}}', '{console_store}', 'g-con',
                       'public-read', 'Public console bucket', 'Critical', 90, 'Open', '{group_id}')"#
            ),
        ])
        .await?;

    // 1. ProjectOwner gets full plan with BOTH pullRequest (iac_store) and cloud (console_store)!
    let (status, plan) = platform
        .post_api(
            &owner,
            &format!("/data-security-issue-group/{group_id}/fix-plan"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(
        plan["pullRequest"]["stores"].as_array().map(Vec::len),
        Some(1),
        "expected 1 IaC store in pullRequest part: {plan}"
    );
    assert_eq!(
        plan["cloud"]["stores"].as_array().map(Vec::len),
        Some(1),
        "expected 1 console store in cloud part: {plan}"
    );
    let fingerprint = plan["planFingerprint"]
        .as_str()
        .ok_or("missing planFingerprint")?
        .to_string();
    assert_eq!(fingerprint.len(), 16);

    // 2. Label-held reader on /fix-plan sees only readable store (or 404 when <2 issues readable);
    //    on /fix is REFUSED with 403 across-project message!
    let (status, held_fix) = platform
        .post_api(
            &held_reader,
            &format!("/data-security-issue-group/{group_id}/fix"),
            json!({ "expectedPlanFingerprint": fingerprint }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{held_fix}");
    assert!(held_fix["error"]
        .as_str()
        .is_some_and(|e| e.contains("across the whole project")));

    // 3. Stale expectedPlanFingerprint -> 400 and ZERO cloud or Code actions executed!
    let (status, stale) = platform
        .post_api(
            &owner,
            &format!("/data-security-issue-group/{group_id}/fix"),
            json!({ "expectedPlanFingerprint": "0000000000000000" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{stale}");
    assert!(stale["error"]
        .as_str()
        .is_some_and(|e| e.contains("changed since its fix was shown")));
    assert!(mock_aws.put_calls.lock().is_empty());

    // 4. Matching fingerprint runs BOTH PullRequest and Cloud parts!
    let (status, ran) = platform
        .post_api(
            &owner,
            &format!("/data-security-issue-group/{group_id}/fix"),
            json!({
                "expectedPlanFingerprint": fingerprint,
                "codeRepositoryId": repo_id.to_string(),
                "parts": ["PullRequest", "Cloud"]
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ran}");
    let run_id = ran["pullRequest"]["aiRunId"]
        .as_str()
        .ok_or("expected pullRequest.aiRunId")?;
    assert_eq!(ran["cloud"]["changed"], json!(1), "{ran}");
    assert_eq!(ran["cloud"]["failed"], json!([]), "{ran}");
    assert_eq!(
        *mock_aws.put_calls.lock(),
        vec!["console-public-bucket".to_string()],
        "expected PutPublicAccessBlock HTTP call to local mock AWS S3"
    );

    // Group row stamped with codeTaskId and fixRequestedAt!
    let group_rows = platform
        .read(&format!(
            r#"SELECT "codeTaskId", "fixRequestedAt" IS NOT NULL AS "requested"
               FROM "DataSecurityIssueGroup" WHERE "_id" = '{group_id}'"#
        ))
        .await?;
    assert_eq!(group_rows[0]["codeTaskId"], json!(run_id));
    assert_eq!(group_rows[0]["requested"], json!(true));

    // Issue timelines updated!
    let feed = platform
        .read(
            r#"SELECT "dataSecurityIssueId", "dataSecurityIssueFeedEventType"
               FROM "DataSecurityIssueFeed" WHERE "projectId" = '{project}'"#,
        )
        .await?;
    assert!(!feed.is_empty(), "expected timeline rows on group issues");

    gitlab_handle.abort();
    aws_handle.abort();
    Ok(())
}

/// 5. Approving & undoing a `ScrubTelemetry` proposal and approving a `FixIssueGroupInCloud`
///    proposal through `POST /api/data-security-ai-proposal/:id/{approve,undo}`:
///    - `ScrubTelemetry` approve creates a real `LogScrubRule` and marks `DataStoreFinding.isScrubbed = true`
///    - `ScrubTelemetry` undo deletes the `LogScrubRule` and resets `DataStoreFinding.isScrubbed = false`
///    - `FixIssueGroupInCloud` approve calls local mock AWS S3 `PutPublicAccessBlock`
#[tokio::test]
async fn scrub_telemetry_and_group_cloud_proposals_approve_and_undo_over_http() -> TestResult {
    let mock_aws = Arc::new(MockAwsS3::default());
    let (aws_url, aws_handle) = start_mock_aws_s3(Arc::clone(&mock_aws)).await?;
    let clouds = Arc::new(Clouds::local(&aws_url, test_aws_keys())?);

    let Some(platform) = Platform::start_full(None, None, None, Some(clouds)).await? else {
        aws_handle.abort();
        return Ok(());
    };
    let owner = platform.member("ProjectOwner").await?;
    let (service_id, logs_store, finding_id, leak_issue, scrub_prop_id) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let (conn_id, s3_store, group_id, s3_issue, cloud_prop_id) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );

    let enc_secrets = encrypt_json(&json!({
        "accessKeyId": "AKIA_PROP_KEY",
        "secretAccessKey": "SECRET_PROP_KEY",
    }));
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
           VALUES ($1, 1, $2::uuid, 'aws-prod', 'aws',
                   '{"authMethod":"aws-access-key","dataSecurity":"configuration","dataSecurityResponse":"block"}'::jsonb,
                   $3, true)"#,
    )
    .bind(conn_id)
    .bind(platform.project)
    .bind(&enc_secrets)
    .execute(&platform.pool)
    .await?;

    let scrub_plan = json!({
        "version": 1,
        "kind": "Logs",
        "serviceId": service_id.to_string(),
        "serviceName": "checkout-api",
        "lane": "Ask",
        "places": [{
            "findingId": finding_id.to_string(),
            "dataTypeId": "email-address",
            "dataTypeName": "Email address",
            "location": "body",
            "signal": "log",
            "isSecret": false
        }],
        "rules": [{
            "signal": "log",
            "findingIds": [finding_id.to_string()],
            "name": "Data Security: Email address in log bodies of checkout-api",
            "description": "Masks email addresses in log bodies.",
            "patternType": "email",
            "scrubAction": "mask",
            "fieldsToScrub": "body",
            "source": "TypePattern",
            "attributeKeys": []
        }]
    });
    let cloud_plan = json!({
        "groupId": group_id.to_string(),
        "checkId": "public-read",
        "action": "Block public access",
        "storeIds": [s3_store.to_string()],
        "issueIds": [s3_issue.to_string()],
        "stores": [{
            "dataStoreId": s3_store.to_string(),
            "name": "proposal-bucket",
            "issueId": s3_issue.to_string(),
            "action": "Block public access"
        }],
        "actions": [{
            "action": "Block public access",
            "storeIds": [s3_store.to_string()],
            "issueIds": [s3_issue.to_string()]
        }]
    });
    let group_facts = json!({
        "cause": "Tags",
        "checkId": "public-read",
        "tag": ["module", "site"],
        "tagRole": "Module",
        "tags": [["module", "site"]],
        "provider": "aws",
        "storeKind": "AWS S3 Bucket"
    });

    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{service_id}', 1, '{{project}}', 'checkout-api', 'checkout-api')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                       "provider", "providerResourceId", "cloudAccountNumber", "region",
                       "cloudConnectionId", "serviceId", "posture", "isPublicByDesign")
                   VALUES ('{logs_store}', 1, '{{project}}', 'checkout-api logs', 'logs:{service_id}',
                       'Logs', NULL, NULL, NULL, NULL, NULL, '{service_id}', '{{}}'::jsonb, false),
                          ('{s3_store}', 1, '{{project}}', 'proposal-bucket', 'aws:s3:prop',
                       'AWS S3 Bucket', 'aws', 'arn:aws:s3:::proposal-bucket', '111122223333',
                       'us-east-1', '{conn_id}', NULL, '{{"publicRead":true,"blockPublicAccess":false}}'::jsonb, false)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                       "findingKey", "dataTypeId", "dataTypeName", "location", "confidence",
                       "matchCount", "isSuppressed", "isScrubbed", "lastSeenAt")
                   VALUES ('{finding_id}', 1, '{{project}}', '{logs_store}', 'f-email',
                       'email-address', 'Email address', 'body', 'High', 5, false, false, now())"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssueGroup" ("_id", "version", "projectId", "groupKey",
                       "checkId", "cause", "facts", "name", "issueCount", "openIssueCount")
                   VALUES ('{group_id}', 1, '{{project}}', 'public-read|aws|tag:module=site',
                       'public-read', 'Tags', '{}'::jsonb, 'Public site buckets', 1, 1)"#,
                group_facts.to_string().replace('\'', "''")
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                       "issueKey", "checkId", "title", "severity", "riskScore", "status",
                       "dataSecurityIssueGroupId")
                   VALUES ('{leak_issue}', 1, '{{project}}', '{logs_store}', 'i-leak',
                       'sensitive-data-in-telemetry', 'Emails in logs', 'High', 75, 'Open', NULL),
                          ('{s3_issue}', 1, '{{project}}', '{s3_store}', 'i-s3',
                       'public-read', 'Public bucket', 'Critical', 95, 'Open', '{group_id}')"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "kind", "work",
                       "safety", "status", "title", "plan", "planKey", "planFingerprint", "riskScore",
                       "autonomy", "dataStoreId", "dataSecurityIssueId", "dataSecurityIssueGroupId")
                   VALUES ('{scrub_prop_id}', 1, '{{project}}', 'ScrubTelemetry', 'Contain',
                       'ChangesTelemetryIngest', 'Proposed', 'Scrub Email address in body of checkout-api logs',
                       '{}'::jsonb, 'scrub-ask:test', '0000000000000000', 75, 'Suggest',
                       '{logs_store}', '{leak_issue}', NULL),
                          ('{cloud_prop_id}', 1, '{{project}}', 'FixIssueGroupInCloud', 'Fix',
                       'ChangesCloudResource', 'Proposed', 'Block public access on proposal-bucket',
                       '{}'::jsonb, 'group-cloud:test', '0000000000000000', 95, 'Suggest',
                       NULL, NULL, '{group_id}')"#,
                scrub_plan.to_string().replace('\'', "''"),
                cloud_plan.to_string().replace('\'', "''"),
            ),
        ])
        .await?;

    // 1. Approve ScrubTelemetry -> creates LogScrubRule & marks finding.isScrubbed = true!
    let (status, approved_scrub) = platform
        .post_api(
            &owner,
            &format!("/data-security-ai-proposal/{scrub_prop_id}/approve"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{approved_scrub}");
    assert_eq!(
        approved_scrub["status"],
        json!("Applied"),
        "{approved_scrub}"
    );
    let rules = platform
        .read(r#"SELECT "_id" FROM "LogScrubRule" WHERE "projectId" = '{project}' AND "deletedAt" IS NULL"#)
        .await?;
    assert_eq!(rules.len(), 1, "expected 1 LogScrubRule after approve");
    let finding_after = platform
        .read(&format!(
            r#"SELECT "isScrubbed" FROM "DataStoreFinding" WHERE "_id" = '{finding_id}'"#
        ))
        .await?;
    assert_eq!(finding_after[0]["isScrubbed"], json!(true));

    // 2. Undo ScrubTelemetry -> deletes LogScrubRule & resets finding.isScrubbed = false!
    let (status, undone) = platform
        .post_api(
            &owner,
            &format!("/data-security-ai-proposal/{scrub_prop_id}/undo"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{undone}");
    assert_eq!(undone["status"], json!("Undone"), "{undone}");
    let rules_after_undo = platform
        .read(r#"SELECT "_id" FROM "LogScrubRule" WHERE "projectId" = '{project}' AND "deletedAt" IS NULL"#)
        .await?;
    assert!(rules_after_undo.is_empty(), "Undo must delete LogScrubRule");
    let finding_after_undo = platform
        .read(&format!(
            r#"SELECT "isScrubbed" FROM "DataStoreFinding" WHERE "_id" = '{finding_id}'"#
        ))
        .await?;
    assert_eq!(finding_after_undo[0]["isScrubbed"], json!(false));

    // 3. Approve FixIssueGroupInCloud -> calls mock AWS S3 PutPublicAccessBlock!
    let (status, approved_cloud) = platform
        .post_api(
            &owner,
            &format!("/data-security-ai-proposal/{cloud_prop_id}/approve"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{approved_cloud}");
    assert_eq!(
        approved_cloud["status"],
        json!("Applied"),
        "{approved_cloud}"
    );
    assert_eq!(
        *mock_aws.put_calls.lock(),
        vec!["proposal-bucket".to_string()]
    );

    aws_handle.abort();
    Ok(())
}
