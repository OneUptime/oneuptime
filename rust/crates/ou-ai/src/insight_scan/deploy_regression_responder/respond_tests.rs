//! Live PostgreSQL, ClickHouse, and mock GitLab transport tests covering
//! `insight_scan/deploy_regression_responder/respond.rs`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{AtomicCacheBackend, CacheError, LocalCacheBackend};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpMethod, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::billing::{AiBilling, RechargeGuard};
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::code_task::access::table;
use crate::daily_usage::AiDailyUsageCounter;
use crate::store::pg::PgAiStore;
use crate::usage::AiUsage;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ENCRYPTION_SECRET: &str = "deploy-reg-respond-secret";
const PREV_SHA: &str = "1111111111111111111111111111111111111111";
const HEAD_SHA: &str = "2222222222222222222222222222222222222222";

#[derive(Debug, Default)]
struct MockGitLabResponderTransport {
    notes_posted: AtomicUsize,
    is_public: bool,
    behind_compare: bool,
    fail_compare: bool,
    fail_pr_lookup: bool,
    fail_note_post: bool,
}

#[derive(Debug)]
struct FailingDedupeCache;

#[async_trait]
impl AtomicCacheBackend for FailingDedupeCache {
    async fn set_if_absent(
        &self,
        _key: &str,
        _value: String,
        _ttl: StdDuration,
    ) -> Result<bool, CacheError> {
        Err(CacheError::Backend("redis down".to_string()))
    }

    async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Ok(None)
    }

    async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
        Err(CacheError::Backend("redis down".to_string()))
    }
}

#[derive(Debug)]
struct BusyDedupeCache;

#[async_trait]
impl AtomicCacheBackend for BusyDedupeCache {
    async fn set_if_absent(
        &self,
        _key: &str,
        _value: String,
        _ttl: StdDuration,
    ) -> Result<bool, CacheError> {
        Ok(false)
    }

    async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Ok(None)
    }

    async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
        Ok(true)
    }
}

#[async_trait]
impl CodeHostTransport for MockGitLabResponderTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = &request.url;
        let method = match request.method {
            CodeHostHttpMethod::Get => "GET",
            CodeHostHttpMethod::Post => "POST",
            CodeHostHttpMethod::Put => "PUT",
            CodeHostHttpMethod::Patch => "PATCH",
            CodeHostHttpMethod::Delete => "DELETE",
        };
        let ok = |v: Value| {
            Ok(CodeHostHttpResponse::new(
                200,
                v.to_string(),
                BTreeMap::new(),
            ))
        };
        let created = |v: Value| {
            Ok(CodeHostHttpResponse::new(
                201,
                v.to_string(),
                BTreeMap::new(),
            ))
        };

        if method == "GET" && url.ends_with("/api/v4/projects/acme%2Fapi") {
            return ok(json!({
                "id": 1,
                "path_with_namespace": "acme/api",
                "default_branch": "main",
                "visibility": if self.is_public { "public" } else { "private" }
            }));
        }
        if method == "GET" && url.contains("/repository/compare") {
            if self.fail_compare {
                return Ok(CodeHostHttpResponse::new(
                    500,
                    "err".to_string(),
                    BTreeMap::new(),
                ));
            }
            if self.behind_compare {
                return ok(json!({ "commits": [], "diffs": [] }));
            }
            return ok(json!({
                "commits": [{
                    "id": HEAD_SHA,
                    "title": "Ship checkout change (!42)",
                    "author_name": "Alice",
                    "committed_date": "2026-10-22T10:00:00Z"
                }],
                "diffs": [{
                    "old_path": "src/checkout.ts",
                    "new_path": "src/checkout.ts",
                    "new_file": false,
                    "deleted_file": false,
                    "renamed_file": false
                }]
            }));
        }
        if method == "GET"
            && url.contains("/merge_requests")
            && url.contains("/repository/commits/")
        {
            if self.fail_pr_lookup {
                return Ok(CodeHostHttpResponse::new(
                    500,
                    "err".to_string(),
                    BTreeMap::new(),
                ));
            }
            return ok(json!([{
                "iid": 42,
                "title": "Ship checkout change",
                "web_url": "https://gitlab.example/acme/api/-/merge_requests/42",
                "author": { "username": "alice" }
            }]));
        }
        if method == "POST" && url.contains("/merge_requests/42/notes") {
            if self.fail_note_post {
                return Ok(CodeHostHttpResponse::new(
                    500,
                    "fail".to_string(),
                    BTreeMap::new(),
                ));
            }
            self.notes_posted.fetch_add(1, Ordering::SeqCst);
            return created(json!({
                "id": 901,
                "body": "alert"
            }));
        }
        Ok(CodeHostHttpResponse::new(
            404,
            "{}".to_string(),
            BTreeMap::new(),
        ))
    }
}

fn precise(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

fn to_sec(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%d %H:%M:%S").to_string()
}

fn owner_props(project_id: Uuid, user_id: Uuid) -> InteractionProps {
    let mut props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn build_code_tasks(
    pool: sqlx::PgPool,
    service: Arc<PgService>,
    transport: Arc<dyn CodeHostTransport>,
) -> CodeTaskApiState {
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let usage = AiUsage::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(
        ai_store.clone(),
        RechargeGuard::without_valkey(),
        false,
        None,
    );
    let auth = Arc::new(InMemoryAuthResolver::new("jwt-deploy-reg"));
    CodeTaskApiState::new(
        auth,
        Arc::clone(&service),
        pool,
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    )
    .with_dashboard_url("https://dash.example.com".to_string())
    .with_code_hosts(CodeHosts::new(service, transport))
}

#[tokio::test]
async fn covers_deploy_regression_response_gitlab_comment_dedupe_cap_and_manual_revert(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch, clickhouse)) =
        ou_db_ch::testing::fresh_clickhouse_tables(&["ChangeEventV1"]).await?
    else {
        return Ok(());
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let conn_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let llm_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let prev_change_id = Uuid::new_v4();
    let head_change_id = Uuid::new_v4();
    let insight_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId", "enableAi")
           VALUES ($1, 1, 'Acme', $2, 'enterprise', TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Ada', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("ada-{user_id}@acme.com"))
    .bind(format!("ada-{user_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'api', $3)"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .bind(format!("api-{svc_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug",
               "llmType", "modelName", "isDefault")
           VALUES ($1, 1, $2, 'OpenAI', $3, 'OpenAI', 'gpt-4o', TRUE)"#,
    )
    .bind(llm_id)
    .bind(project_id)
    .bind(format!("llm-{llm_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key",
               "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES ($1, 1, $2, 'Runner', $3, $4, FALSE, TRUE, TRUE, TRUE, NOW())"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("runner-{runner_id}"))
    .bind(ou_crypto::encrypt("runner-key", ENCRYPTION_SECRET))
    .execute(&pool)
    .await?;

    let conn_row: Map<String, Value> = json!({
        "_id": conn_id.to_string(),
        "projectId": project_id.to_string(),
        "provider": "GitLab",
        "hostUrl": "https://gitlab.example",
        "accountLogin": "bot",
        "credentials": json!({ "token": "glpat-resp-test", "username": "bot" }).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .ok_or("map")?;
    service
        .create(
            table("CodeRepositoryConnection")?,
            conn_row,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;

    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "repositoryUrl", "codeRepositoryConnectionId", "isProductionReviewEnabled",
               "productionReviewPullRequestContent", "maxOpenFixPullRequests")
           VALUES ($1, 1, $2, 'api', $3, 'GitLab', 'acme', 'api', 'main',
               'https://gitlab.example/acme/api', $4, TRUE, 'Review', 5)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("api-{repo_id}"))
    .bind(conn_id)
    .execute(&pool)
    .await?;

    // Previous deploy + regressed head deploy in ClickHouse!
    let ch_rows = format!(
        "{}\n{}\n",
        json!({
            "_id": prev_change_id.to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": svc_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": precise(now - Duration::hours(2)),
            "eventType": "deployment",
            "title": "Prev deploy",
            "attributes": {
                "commitSha": PREV_SHA,
                "repositoryUrl": "https://gitlab.example/acme/api",
                "environment": "production"
            },
            "retentionDate": to_sec(now + Duration::days(30)),
            "createdAt": to_sec(now),
        }),
        json!({
            "_id": head_change_id.to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": svc_id.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": precise(now - Duration::minutes(15)),
            "eventType": "deployment",
            "title": "Head deploy",
            "attributes": {
                "commitSha": HEAD_SHA,
                "repositoryUrl": "https://gitlab.example/acme/api",
                "environment": "production"
            },
            "retentionDate": to_sec(now + Duration::days(30)),
            "createdAt": to_sec(now),
        })
    );
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1Local", ch_rows.as_bytes())
        .await?;

    let evidence = json!({
        "deployRegression": {
            "changeId": head_change_id.to_string(),
            "changeTime": (now - Duration::minutes(15)).to_rfc3339(),
            "changeTitle": "Head deploy",
            "commitSha": HEAD_SHA,
            "environment": "production",
            "reasons": ["Error rate spiked 5x"],
            "before": {
                "spanCount": 100,
                "errorSpanCount": 1,
                "p99Ms": 120.0,
                "exceptionCount": 0,
                "durationMinutes": 30
            },
            "after": {
                "spanCount": 100,
                "errorSpanCount": 25,
                "p99Ms": 450.0,
                "exceptionCount": 12,
                "durationMinutes": 15
            }
        }
    });
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "title", "detailMarkdown",
               "insightType", "severity", "status", "fingerprint", "serviceName",
               "telemetryServiceId", "evidence", "firstSeenAt", "lastSeenAt")
           VALUES ($1, 1, $2, 'Deploy regression on api', 'Detail', 'DeployRegression',
               'High', 'ActionRequired', 'fp-dr-1', 'api', $3, $4, NOW(), NOW())"#,
    )
    .bind(insight_id)
    .bind(project_id)
    .bind(svc_id)
    .bind(&evidence)
    .execute(&pool)
    .await?;

    let transport = Arc::new(MockGitLabResponderTransport::default());
    let code_tasks = build_code_tasks(pool.clone(), Arc::clone(&service), transport.clone());
    let cache = LocalCacheBackend::new(100);

    // 1. project_enable_ai = false skips cleanly.
    let skipped = respond_to_deploy_regression(
        &pool,
        Some(&clickhouse),
        Some(&code_tasks),
        Some(&cache),
        project_id,
        insight_id,
        false,
        false,
        now,
    )
    .await;
    assert!(skipped.response.is_none());

    // 2. respond_to_deploy_regression (non-K8s, opt-in false): resolves PR !42, prepares Git revert proposal, posts 1 GitLab note!
    let res1 = respond_to_deploy_regression(
        &pool,
        Some(&clickhouse),
        Some(&code_tasks),
        Some(&cache),
        project_id,
        insight_id,
        true,
        false,
        now,
    )
    .await;
    let resp1 = res1.response.as_ref().ok_or("expected response")?;
    assert_eq!(resp1.previous_commit_sha.as_deref(), Some(PREV_SHA));
    assert_eq!(resp1.offending_pull_requests.len(), 1);
    assert_eq!(resp1.offending_pull_requests[0].number, 42);
    assert_eq!(resp1.commented_pull_requests.len(), 1);
    assert_eq!(transport.notes_posted.load(Ordering::SeqCst), 1);
    assert_eq!(
        resp1.git_revert.as_ref().map(|g| g.status.as_str()),
        Some("Available")
    );

    // 3. Re-running respond_to_deploy_regression with opt-in true deduplicates PR comment (still 1 note) and queues auto Git revert PR!
    let res2 = respond_to_deploy_regression(
        &pool,
        Some(&clickhouse),
        Some(&code_tasks),
        Some(&cache),
        project_id,
        insight_id,
        true,
        true,
        now,
    )
    .await;
    assert_eq!(transport.notes_posted.load(Ordering::SeqCst), 1);
    assert!(res2.fix_ai_run_id.is_some());

    // 4. create_revert_pull_request_for_insight: invalid repo UUID, missing insight, and idempotent already_existed!
    let props = owner_props(project_id, user_id);
    assert!(create_revert_pull_request_for_insight(
        &code_tasks,
        Some(&clickhouse),
        &props,
        project_id,
        insight_id,
        user_id,
        Some("bad-uuid"),
    )
    .await
    .is_err());
    assert!(create_revert_pull_request_for_insight(
        &code_tasks,
        Some(&clickhouse),
        &props,
        project_id,
        Uuid::new_v4(),
        user_id,
        None,
    )
    .await
    .is_err());
    let dup = create_revert_pull_request_for_insight(
        &code_tasks,
        Some(&clickhouse),
        &props,
        project_id,
        insight_id,
        user_id,
        Some(&repo_id.to_string()),
    )
    .await?;
    assert!(dup.already_existed);
    assert_eq!(Some(dup.ai_run_id), res2.fix_ai_run_id);

    // 5. Second fresh insight -> manual create_revert_pull_request_for_insight creates a new CodeFix task & marks insight FixOpened!
    let insight2_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "title", "detailMarkdown",
               "insightType", "severity", "status", "fingerprint", "serviceName",
               "telemetryServiceId", "evidence", "firstSeenAt", "lastSeenAt")
           VALUES ($1, 1, $2, 'Deploy regression 2', 'Detail', 'DeployRegression',
               'High', 'ActionRequired', 'fp-dr-2', 'api', $3, $4, NOW(), NOW())"#,
    )
    .bind(insight2_id)
    .bind(project_id)
    .bind(svc_id)
    .bind(&evidence)
    .execute(&pool)
    .await?;
    let manual = create_revert_pull_request_for_insight(
        &code_tasks,
        Some(&clickhouse),
        &props,
        project_id,
        insight2_id,
        user_id,
        None,
    )
    .await?;
    assert!(!manual.already_existed);

    // 6. Exercise all early-exit, guardrail, comment-skip, dedupe, and fallback branches!
    assert!(respond_to_deploy_regression(
        &pool,
        Some(&clickhouse),
        Some(&code_tasks),
        Some(&cache),
        project_id,
        Uuid::new_v4(),
        true,
        false,
        now,
    )
    .await
    .response
    .is_none());

    let bad_ev_insight = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "title", "detailMarkdown",
               "insightType", "severity", "status", "fingerprint", "evidence", "firstSeenAt", "lastSeenAt")
           VALUES ($1, 1, $2, 'Other', 'Detail', 'NewException', 'Low', 'Open', 'fp-non-dr', $3, NOW(), NOW())"#,
    )
    .bind(bad_ev_insight)
    .bind(project_id)
    .bind(json!({ "deployRegression": { "changeId": "   ", "changeTime": now.to_rfc3339(), "changeTitle": "x", "before": { "errorSpanCount": 0, "spanCount": 1, "exceptionCount": 0, "durationMinutes": 5 }, "after": { "errorSpanCount": 1, "spanCount": 1, "exceptionCount": 1, "durationMinutes": 5 }, "reasons": [] } }))
    .execute(&pool)
    .await?;
    assert!(respond_to_deploy_regression(
        &pool,
        Some(&clickhouse),
        Some(&code_tasks),
        Some(&cache),
        project_id,
        bad_ev_insight,
        true,
        false,
        now,
    )
    .await
    .response
    .is_none());
    assert!(create_revert_pull_request_for_insight(
        &code_tasks,
        Some(&clickhouse),
        &props,
        project_id,
        bad_ev_insight,
        user_id,
        None,
    )
    .await
    .is_err());

    assert!(acquire_dedupe_key(None, "k").await);
    release_dedupe_key(None, "k").await;
    assert!(acquire_dedupe_key(Some(&FailingDedupeCache), "k").await);
    release_dedupe_key(Some(&FailingDedupeCache), "k").await;
    assert!(!acquire_dedupe_key(Some(&BusyDedupeCache), "k").await);

    let loaded_repo = load_insight(&pool, project_id, insight_id)
        .await?
        .ok_or("insight")?;
    let parsed_ev = parse_deploy_regression_evidence(loaded_repo.evidence.as_ref()).ok_or("ev")?;
    let mut ctx =
        resolve_deploy_context(Some(&clickhouse), project_id, &loaded_repo, &parsed_ev).await;
    ctx.fields.pull_request = Some("#99".to_string());

    let no_ct = resolve_offending_pull_requests(None, project_id, None, &ctx).await;
    assert_eq!(no_ct.offending_pull_requests.len(), 1);

    let git_repo = LoadedRepository {
        id: Uuid::new_v4(),
        name: Some("git-only".to_string()),
        repository_hosted_at: Some("Git".to_string()),
        organization_name: Some("acme".to_string()),
        repository_name: Some("git-only".to_string()),
        main_branch_name: Some("main".to_string()),
        repository_url: None,
        github_app_installation_id: None,
        is_production_review_enabled: true,
        production_review_pull_request_content: ProductionReviewPullRequestContent::Review,
        max_open_fix_pull_requests: Some(0),
    };
    let git_res =
        resolve_offending_pull_requests(Some(&code_tasks), project_id, Some(&git_repo), &ctx).await;
    assert_eq!(git_res.offending_pull_requests.len(), 1);

    let unbound_gh_repo = LoadedRepository {
        repository_hosted_at: Some("GitHub".to_string()),
        github_app_installation_id: Some("unbound-inst".to_string()),
        ..git_repo.clone()
    };
    let _ = open_commit_reader(&code_tasks, project_id, &unbound_gh_repo).await;
    let _ = open_comment_host(
        &code_tasks,
        project_id,
        &unbound_gh_repo,
        CodeRepositoryType::GitHub,
    )
    .await;

    let fail_tr = Arc::new(MockGitLabResponderTransport {
        fail_compare: true,
        fail_pr_lookup: true,
        fail_note_post: true,
        is_public: true,
        ..MockGitLabResponderTransport::default()
    });
    let ct_fail = build_code_tasks(pool.clone(), Arc::clone(&service), fail_tr);
    let real_gl_repo = resolve_repository(
        &pool,
        project_id,
        &ctx.fields,
        loaded_repo.service_name.as_deref(),
    )
    .await
    .ok_or("gl repo")?;
    let fail_pr_res =
        resolve_offending_pull_requests(Some(&ct_fail), project_id, Some(&real_gl_repo), &ctx)
            .await;
    assert_eq!(fail_pr_res.compare_status, None);

    let behind_tr = Arc::new(MockGitLabResponderTransport {
        behind_compare: true,
        ..MockGitLabResponderTransport::default()
    });
    let ct_behind = build_code_tasks(pool.clone(), Arc::clone(&service), behind_tr);
    let behind_res =
        resolve_offending_pull_requests(Some(&ct_behind), project_id, Some(&real_gl_repo), &ctx)
            .await;
    assert!(behind_res.is_rollback_or_noop);

    let (p_noop, r_noop) = handle_non_kubernetes_revert(
        &pool,
        Some(&code_tasks),
        None,
        project_id,
        true,
        &loaded_repo,
        &parsed_ev,
        None,
        Some(&real_gl_repo),
        None,
        &ctx,
        &behind_res,
    )
    .await;
    assert_eq!(p_noop.status, "NotApplicable");
    assert!(r_noop.is_none());

    let ctx_no_sha = ResolvedDeployContext {
        fields: ctx.fields.clone(),
        commit_sha: None,
        previous_commit_sha: None,
    };
    let (p_nosha, _) = handle_non_kubernetes_revert(
        &pool,
        Some(&code_tasks),
        None,
        project_id,
        true,
        &loaded_repo,
        &parsed_ev,
        None,
        Some(&real_gl_repo),
        None,
        &ctx_no_sha,
        &no_ct,
    )
    .await;
    assert_eq!(p_nosha.status, "NotApplicable");

    let (p_norepo, _) = handle_non_kubernetes_revert(
        &pool,
        Some(&code_tasks),
        None,
        project_id,
        true,
        &loaded_repo,
        &parsed_ev,
        None,
        None,
        None,
        &ctx,
        &no_ct,
    )
    .await;
    assert_eq!(p_norepo.status, "NotApplicable");

    let mut loaded_with_run = loaded_repo.clone();
    loaded_with_run.fix_ai_run_id = Some(Uuid::new_v4());
    let (p_exist, _) = handle_non_kubernetes_revert(
        &pool,
        Some(&code_tasks),
        None,
        project_id,
        true,
        &loaded_with_run,
        &parsed_ev,
        None,
        Some(&real_gl_repo),
        None,
        &ctx,
        &no_ct,
    )
    .await;
    assert_eq!(p_exist.status, "AlreadyQueued");

    let mut fresh_insight = loaded_repo.clone();
    fresh_insight.id = Uuid::new_v4();
    fresh_insight.fix_ai_run_id = None;
    let mut paused_repo = real_gl_repo.clone();
    paused_repo.max_open_fix_pull_requests = Some(0);
    let (p_zero, _) = handle_non_kubernetes_revert(
        &pool,
        Some(&code_tasks),
        None,
        project_id,
        true,
        &fresh_insight,
        &parsed_ev,
        None,
        Some(&paused_repo),
        None,
        &ctx,
        &no_ct,
    )
    .await;
    assert!(p_zero
        .reason
        .as_deref()
        .unwrap_or_default()
        .contains("setting is 0"));

    let cap_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed')"#,
    )
    .bind(cap_run_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId", "aiRunId", "title", "pullRequestState")
           VALUES ($1, 1, $2, $3, $4, 'Open fix', 'open')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(real_gl_repo.id)
    .bind(cap_run_id)
    .execute(&pool)
    .await?;
    let mut capped_repo = real_gl_repo.clone();
    capped_repo.max_open_fix_pull_requests = Some(1);
    let (p_cap, _) = handle_non_kubernetes_revert(
        &pool,
        Some(&code_tasks),
        None,
        project_id,
        true,
        &fresh_insight,
        &parsed_ev,
        None,
        Some(&capped_repo),
        None,
        &ctx,
        &no_ct,
    )
    .await;
    assert!(p_cap.reason.as_deref().unwrap_or_default().contains("cap"));

    let (p_busy, _) = handle_non_kubernetes_revert(
        &pool,
        Some(&code_tasks),
        Some(&BusyDedupeCache),
        project_id,
        true,
        &fresh_insight,
        &parsed_ev,
        None,
        Some(&real_gl_repo),
        None,
        &ctx,
        &no_ct,
    )
    .await;
    assert_eq!(p_busy.status, "AlreadyQueued");

    let sample_prs = vec![OffendingPullRequestEvidence {
        number: 42,
        title: Some("Ship checkout".to_string()),
        url: Some("https://gitlab.example.com/acme/api/-/merge_requests/42".to_string()),
        author_login: Some("alice".to_string()),
        merged_at: None,
        commit_shas: vec![HEAD_SHA.to_string()],
    }];
    for (ct_opt, repo_opt, prs_slice) in [
        (Some(&code_tasks), Some(&real_gl_repo), &[][..]),
        (Some(&code_tasks), None, sample_prs.as_slice()),
        (Some(&code_tasks), Some(&git_repo), sample_prs.as_slice()),
        (None, Some(&real_gl_repo), sample_prs.as_slice()),
        (
            Some(&code_tasks),
            Some(&unbound_gh_repo),
            sample_prs.as_slice(),
        ),
    ] {
        let (_, skip) = post_offending_pull_request_comments(
            ct_opt,
            None,
            project_id,
            &fresh_insight,
            &parsed_ev,
            None,
            repo_opt,
            Some(HEAD_SHA),
            prs_slice,
            None,
            None,
            now,
        )
        .await;
        assert!(skip.is_some());
    }
    let mut disabled_repo = real_gl_repo.clone();
    disabled_repo.is_production_review_enabled = false;
    let (_, skip_off) = post_offending_pull_request_comments(
        Some(&code_tasks),
        None,
        project_id,
        &fresh_insight,
        &parsed_ev,
        None,
        Some(&disabled_repo),
        Some(HEAD_SHA),
        &sample_prs,
        None,
        None,
        now,
    )
    .await;
    assert!(skip_off.is_some());

    let (posted_fail, _) = post_offending_pull_request_comments(
        Some(&ct_fail),
        Some(&cache),
        project_id,
        &fresh_insight,
        &parsed_ev,
        None,
        Some(&real_gl_repo),
        Some(HEAD_SHA),
        &sample_prs,
        None,
        None,
        now,
    )
    .await;
    assert!(posted_fail.is_empty());

    let (posted_busy, _) = post_offending_pull_request_comments(
        Some(&code_tasks),
        Some(&BusyDedupeCache),
        project_id,
        &fresh_insight,
        &parsed_ev,
        None,
        Some(&real_gl_repo),
        Some(HEAD_SHA),
        &sample_prs,
        None,
        None,
        now,
    )
    .await;
    assert!(posted_busy.is_empty());

    let pub_tr = Arc::new(MockGitLabResponderTransport {
        is_public: true,
        ..MockGitLabResponderTransport::default()
    });
    let ct_pub = build_code_tasks(pool.clone(), Arc::clone(&service), pub_tr);
    let (posted_pub, _) = post_offending_pull_request_comments(
        Some(&ct_pub),
        None,
        project_id,
        &fresh_insight,
        &parsed_ev,
        None,
        Some(&real_gl_repo),
        Some(HEAD_SHA),
        &sample_prs,
        None,
        None,
        now,
    )
    .await;
    assert_eq!(posted_pub.len(), 1);
    assert_eq!(posted_pub[0].posting, "Link");

    Ok(())
}
